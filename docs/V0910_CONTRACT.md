# OpenHIGHWAY v0.9.10 Stabilization Contract (Pre-v1.0.0)

Status: **Locked** (Architect contract for parallel Backend + Desktop UI implementation).

This contract closes the four Medium / v0.9.9 regressions and targeted low-risk polish items reported by real-hardware Windows 11 and macOS M1 Pro QA before tagging the symbolic `v1.0.0` GA release.

---

## 1. Shared Wire Contracts (Locked in `openhighway-core` & `protocol.ts`)

### 1.1 `LvsResult` Run & Fingerprint Binding (`crates/openhighway-core/src/v034.rs`, `protocol.ts`)

Two backward-compatible optional fields are added to `LvsResult`:

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub run_id: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub sources_fingerprint: Option<String>,
```

TypeScript mirror (`apps/desktop/ui/src/contracts/protocol.ts`):

```ts
export interface LvsResult {
  // ... existing fields unchanged ...
  run_id?: string | null;
  sources_fingerprint?: string | null;
}
```

**Semantics:**
- When `RunManager::run_lvs` verifies the latest flow run (`comparison.is_of_latest_run()`), it records `result.run_id = latest_run_id` (when a flow run exists) and `result.sources_fingerprint = sources_fingerprint(&root, &request.project).ok()` before calling `save_lvs_result`.
- When LVS is invoked on explicit custom GDS/netlist paths (`!comparison.is_of_latest_run()`), `run_id` remains `None`.
- Legacy pre-v0.9.10 `lvs_result.json` files omit both fields (`None` / `undefined`).
- The Desktop UI (`Verification.tsx`) MUST NEVER attach a persisted `LvsResult` to a flow run that did not run LVS:
  - If `result.run_id` is present: display it only when `result.run_id === latestRunId` (and matching project/backend/pdk/top).
  - If `result.run_id` is absent (legacy pre-v0.9.10 saved file): display it only when the latest run's `metrics.digital?.lvs_errors != null`.
  - When `result.sources_fingerprint` is present and differs from the live project `sources_fingerprint`, display the `Outdated` cue on the LVS summary card (consistent with LEC/CDC/SDC/PEX).

### 1.2 `RunRecord.floorplan_snapshot` Legacy vs. Recorded-Auto Semantics (`metrics.rs`, `v040.rs`, `protocol.ts`)

`FloorplanPlan` gains `pub fn is_empty(&self) -> bool` in `crates/openhighway-core/src/v040.rs`, returning `true` when `die_area_um`, `core_area_um`, `snap_grid_um`, `padring` are all `None` and `macro_placements`, `io_pin_groups` are both empty.

Wire semantics of `RunRecord.floorplan_snapshot: Option<FloorplanPlan>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`):
- **Omitted in JSON (`None` in Rust / `undefined` in TS):** Legacy pre-v0.9.10 run record with no captured floorplan snapshot. UI `Restore Settings` leaves the project's current `floorplan` untouched (existing legacy behavior).
- **Present as an empty `FloorplanPlan` object (`Some(FloorplanPlan::default())` in Rust, `is_empty() == true`):** v0.9.10+ run that explicitly used an automatic / empty floorplan. UI `Restore Settings` clears `project.floorplan` back to `null` (Auto) and includes `"Floorplan"` in the restored list.
- **Present as a non-empty `FloorplanPlan` object:** Explicit die/core bounds, macros, I/O pins, or padring. UI restores it verbatim and includes `"Floorplan"` in the restored list.

### 1.3 Canonical Default & Empty-Floorplan Equivalence (macOS #44 & #45)

Both Backend fingerprinting and Desktop UI manifest state MUST treat implicit schema defaults and empty `FloorplanPlan` objects identically to omitted/null fields:
- **Backend (`crates/openhighway-workspace/src/fingerprint.rs`):**
  - Treat `Some(fp)` with `fp.is_empty() == true` identically to `None` when hashing `project.floorplan`.
  - Canonicalize backend config keys whose values equal the backend's implicit schema default (across ORFS, LibreLane, and SPICE schemas) so an omitted key and an explicit-default value produce the **exact same** SHA-256 fingerprint across `sources_fingerprint`, `lec_fingerprint`, `cdc_fingerprint`, `sdc_fingerprint`, and `dynamic_power_fingerprint`.
- **Frontend (`apps/desktop/ui/src/**`):**
  - When the user edits a config field back to its implicit schema default (when the saved baseline omitted it) or clicks `Clear bounds` in `FloorplanEditor` leaving an all-empty floorplan, normalize the in-memory `project` state to match the canonical representation (removing the redundant default key or collapsing the empty floorplan object to `null`) so in-memory state, dirty `*` indicator, on-disk `.ohw`, and backend fingerprints never diverge.

---

## 2. Backend Scope (Claude)

Allowed paths: `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`.
Forbidden paths: `crates/openhighway-core/**`, `apps/desktop/ui/**`, `docs/**`.

1. **LVS run & fingerprint binding (Windows #1):** Populate `result.run_id` and `result.sources_fingerprint` in `RunManager::run_lvs` (`crates/openhighway-executor/src/manager.rs`) before `save_lvs_result`. Ensure `get_post_lvs` returns them intact. Add unit tests verifying persistence and non-latest custom-path behavior.
2. **Always record `floorplan_snapshot` on v0.9.10+ runs (Windows #2 / macOS #41):** In `crates/openhighway-executor/src/run.rs`, set `floorplan_snapshot: Some(self.project.floorplan.clone().unwrap_or_default())` so runs with automatic die size serialize a present empty `FloorplanPlan` object instead of omitting the key. Update `crates/openhighway-executor/src/tests.rs` accordingly and verify serialization distinguishes `None` (omitted) vs `Some(FloorplanPlan::default())` (present).
3. **Canonical config-default & empty-floorplan fingerprinting (macOS #44 / #45):** In `crates/openhighway-workspace/src/fingerprint.rs`, normalize `FloorplanPlan::is_empty()` to `None` and normalize backend schema default values (for all known ORFS, LibreLane, and SPICE config fields, including `hdl_frontend`, `clock_period_ns`, `clock_port`, `core_utilization`, `place_density`, `abc_area`, `build_as_hard_macro`, `sdc_file`, etc.) so omitted vs explicit-default keys hash identically across all 5 fingerprints (`sources`, `lec`, `cdc`, `sdc`, `dynamic_power`). Add thorough unit tests.
4. **Sweep & Auto-Tune multiline error preservation (macOS #46):** In `crates/openhighway-executor/src/sweep.rs` (and Auto-Tune failure reporting), preserve all consecutive `LogSeverity::Error` lines for the failure reason (not just the last line like `Command: colima start`) so Docker/Colima connection failures show the full diagnosis. Also do NOT append `"relax the constraints before retrying"` when all trials failed due to an infrastructure/runtime/Docker error rather than EDA/timing/constraint failure.
5. **Fix false `"Removed containers of earlier commands that were killed: 1"` CLI message (Windows small #2 / macOS #45):** Diagnose why `remove_orphaned_containers()` in `openhighway-runtime` / `apps/cli/src/main.rs` counts recently exited or concurrently exiting containers of normal commands as killed orphans, and fix the liveness/ownership filter so normal sequential or concurrent CLI commands NEVER print that false message (while genuinely orphaned containers whose owner PID is dead are still cleaned up).
6. **Small CLI consistency fixes (Windows small #1, #3 / macOS #45):**
   - `openhighway run`: block missing or unreadable user `sdc_file` in preflight before launching synthesis (matching `openhighway check`).
   - `openhighway cdc`: report `"Source file cannot be read"` (matching `check` and `run`) when an RTL source lacks read permission, instead of `"the module '...' is not in the sources"`.
   - Docker-not-found messaging: prevent `openhighway run` from printing the same Docker hint twice, and ensure `openhighway check` includes the actionable start command when Docker/Colima is stopped.

---

## 3. Desktop UI Scope (Codex)

Allowed paths: `apps/desktop/ui/**` (excluding `apps/desktop/ui/src/contracts/protocol.ts`).
Forbidden paths: `apps/desktop/ui/src/contracts/protocol.ts`, `crates/**`, `apps/desktop/src-tauri/**`, `docs/**`.

1. **LVS per-run binding & Outdated cue (Windows #1):** In `Verification.tsx` (and its callers), validate persisted `getPostLvs` results against the active run: ignore if `result.run_id` is set and `result.run_id !== latestRunId`, or if `result.run_id` is absent (legacy) and the latest run has `metrics.digital?.lvs_errors == null`. Also show `Outdated` when `result.sources_fingerprint` is present and differs from the current project `sources_fingerprint`.
2. **In-memory normalization of default-reverted config & `Clear bounds` (macOS #44 / #45):**
   - When a Flow Config field is edited back to its implicit schema default (and was omitted in `saved`), remove the redundant key in live `project.config` (or normalize live project state on edit) so memory matches disk and `Outdated` never triggers on reload.
   - When `Clear bounds` in `FloorplanEditor` clears die/core bounds and leaves no remaining floorplan data (`die_area_um`, `core_area_um`, `snap_grid_um`, `macro_placements`, `io_pin_groups`, `padring`), collapse `project.floorplan` cleanly to `null` (clearing `*` and `Outdated` when reverting to an untouched Auto floorplan).
3. **Auto-size floorplan restoration in `Restore Settings` (Windows #2 / macOS #41):** In `floorplan.ts` (`snapshotSettings`), when `recorded !== undefined`, normalize an all-empty `FloorplanPlan` object (all optional fields nullish, both arrays empty) to `null` so restoring an Auto-size v0.9.10+ run clears any explicit die/core/macros/pins back to Auto cleanly without leaving an empty object, while preserving legacy pre-v0.9.10 skipping when `recorded === undefined`.
4. **ORFS `slew` and `capacitance` violations in status bar (macOS #42):** In `timingOverview.ts`, also read `metrics.extra.limit_violations` (where ORFS records `max_slew_violations` / `max_cap_violations` / `max_transition_violations` / `max_capacitance_violations`) so status bar and window title display slew and capacitance counts for ORFS just like LibreLane.
5. **Preserve active Layout sub-tab during live runs (macOS #45):** Prevent stage completion during an active run from kicking the user out of `Floorplan Editor` or `I/O Padring` back to `GDS/DEF Viewer` (avoid remounting `Layout` on new stage artifacts in `App.tsx`, in both main and detached windows, while still refreshing available stage checkpoints without extra canvas renders).
6. **UI polish bundle (Windows & macOS small items):**
   - Wide PVT table horizontal scroll: make the `Corner` column `position: sticky; left: 0` with opaque table background so corner names stay visible while scrolling horizontally; prevent mid-word wrapping of corner names like `ff_m40c` (`white-space: nowrap`) in summary cards.
   - Source editor `Ctrl+F` find bar: style search controls cleanly in a horizontal row (fix unstyled vertically stacked buttons on Windows).
   - `"Settings applied"` notification banner: prevent ~28px layout shift (match the non-shifting overlay/fixed-slot treatment used for the run-completion banner).
   - LibreLane live metrics: show `Current stage (typical)` subtitle on `WNS` and `Fmax` tiles during an active LibreLane run (matching the Power tile).
   - Unsaved PDK change before Run: ensure Flow Navigator live `DEF`, `ODB`, and `Resume` buttons still appear during execution when PDK was changed without saving first.

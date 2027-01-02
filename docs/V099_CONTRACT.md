# OpenHIGHWAY v0.9.9 Final Pre-v1.0.0 Stabilization Contract

Status: **LOCKED** by Architect (Antigravity) on `main`.
Scope: Minimal additive shared wire contracts and persistence endpoint contracts for `v0.9.9` (final polish round before the symbolic `v1.0.0` GA release).

All additions in `crates/openhighway-core/**` and `apps/desktop/ui/src/contracts/protocol.ts` are strictly backward-compatible (`#[serde(default, skip_serializing_if = "Option::is_none")]` / optional TypeScript properties). Neither backend nor frontend workers may modify `crates/openhighway-core/**` or `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Shared Struct Additions

### 1.1 Run Floorplan Snapshot (`#M41`, `#W16`)
- **Rust (`crates/openhighway-core/src/metrics.rs`) & TS (`apps/desktop/ui/src/contracts/protocol.ts`):**
  - `RunRecord.floorplan_snapshot?: FloorplanPlan | null`
- **Backend Rule:** Capture `project.floorplan.clone()` in `crates/openhighway-executor/src/run.rs` when recording a run so historical runs retain their exact die/core bounds, macro placements, halos, and IO pin assignments.
- **UI Rule:** In `Restore Settings` (`App.tsx`), when `record.floorplan_snapshot` is present (including restoring back to `null` / empty when a digital run had a recorded snapshot or clearing/restoring bounds & placements cleanly), restore `project.floorplan` alongside `config_snapshot` and `pdk` (and preserve it in the one-step Undo snapshot!). Clearly state in the status toast whether Floorplan was restored (older pre-v0.9.9 runs without `floorplan_snapshot` continue to report `Flow Config, PDK`).

### 1.2 Analog PEX Staleness Fingerprint (`#W-new-3`)
- **Rust (`crates/openhighway-core/src/v051.rs`) & TS (`apps/desktop/ui/src/contracts/protocol.ts`):**
  - `AnalogPexResult.sources_fingerprint?: string | null`
- **Backend Rule:** Capture `analog_verify_fingerprint` (matching `AnalogVerifyResult.sources_fingerprint` and the Tapeout checklist's PEX freshness rule) at PEX extraction start, store it on `AnalogPexResult`, and persist the latest PEX result under `.openhighway-work/<project_id>/analog_pex.json`.
- **UI Rule:** Compare `pex.sources_fingerprint` against `FingerprintResponse.analog_verify_fingerprint` (or `sources_fingerprint` fallback) and display an `Outdated` badge on the PEX card whenever they differ (matching the adjacent DRC and LVS cards).

---

## 2. Persistence & Retrieval Endpoint Contracts

To guarantee 100% alignment between Rust HTTP/Tauri backends and React UI across project reopen and floorplan-only edits:

### 2.1 CDC & SDC Audit Persistence (`#M13`, `#W-small` — already implemented in backend v0.9.8)
- **HTTP:**
  - `POST /api/rtl/cdc-audit/latest` — JSON body `CdcAuditRequest` (`{ project }`) → `CdcAuditResponse | null`
  - `POST /api/digital/sdc-audit/latest` — JSON body `SdcAuditRequest` (`{ project }`) → `SdcAuditResponse | null`
- **Tauri IPC:**
  - `get_cdc_audit` — args `{ req: CdcAuditRequest }` → `CdcAuditResponse | null`
  - `get_sdc_audit` — args `{ req: SdcAuditRequest }` → `SdcAuditResponse | null`
- **Semantics:** Backend checks floorplan-independent RTL/SDC inputs (`cdc_fingerprint` / `sdc_fingerprint`). When inputs still match, backend refreshes `result.sources_fingerprint` to the project's current `sources_fingerprint` so pure floorplan/hold-margin edits do NOT falsely mark CDC/SDC `Outdated`.
- **UI Rule:** Call `getCdcAudit` and `getSdcAudit` on project open AND re-query when `FingerprintResponse.sources_fingerprint` changes while an audit result is displayed so floorplan/hold-margin changes clear false `Outdated` badges automatically.

### 2.2 Digital LVS Detail Persistence (`#W-small`)
- **HTTP:** `GET /api/signoff/lvs/{project_id}` → `LvsResult | null`
- **Tauri IPC:** `get_post_lvs` — args `{ projectId: string }` (Rust `project_id: String`) → `LvsResult | null`
- **Backend Rule:** Persist the latest `LvsResult` under `.openhighway-work/<project_id>/lvs_result.json` whenever digital LVS completes (cleared on Clean Build), and return it from `get_post_lvs` / `GET /api/signoff/lvs/{project_id}`.
- **UI Rule:** Hydrate LVS details via `getPostLvs(project.id)` when opening a project so LVS detailed results persist across app restart/reopen.

### 2.3 Analog PEX Result Persistence (`#W-new-3`)
- **HTTP:** `GET /api/analog/pex/{project_id}` → `AnalogPexResult | null`
- **Tauri IPC:** `get_analog_pex` — args `{ projectId: string }` (Rust `project_id: String`) → `AnalogPexResult | null`
- **Backend Rule:** Persist the latest `AnalogPexResult` (including `sources_fingerprint`) under `.openhighway-work/<project_id>/analog_pex.json` (cleared on Clean Build; clear stale `pex_netlist_path` if missing on disk), and return it from `get_analog_pex` / `GET /api/analog/pex/{project_id}`.
- **UI Rule:** Hydrate the PEX card via `getAnalogPex(project.id)` when opening an Analog/Mixed-Signal project and render the `Outdated` badge whenever `sources_fingerprint` differs from `analog_verify_fingerprint`.

---

## 3. Ownership & Verification Boundaries

- **Backend (`feat/v099-polish-backend`):** `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`. Gates: `RUSTFLAGS="-D warnings" cargo test --workspace` and `src-tauri` tests (0 warnings, 0 failures).
- **Frontend UI (`feat/v099-polish-ui`):** `apps/desktop/ui/**` ONLY (excluding `apps/desktop/ui/src/contracts/protocol.ts`, `apps/desktop/ui/src/WaveViewer.tsx`, and core canvas/camera/reprojection/Ruler render loops in `apps/desktop/ui/src/Layout.tsx`). Gates: `typecheck`, `build` (0 chunk warnings), all Node unit tests, full Chromium regression suite, 0px overflow at 900/1280/1600px, 0 extra Layout renders, 0 case-insensitive filename collisions.

# OpenHIGHWAY v0.9.3 Polish Contract — Dynamic Power Live QA Fixes (`#153`–`#157`)

> **Status:** Contract locked on `main` (surgical stabilization pass before 3-machine real hardware testing & `v1.0.0` GA).
> **Scope:** Resolves all 5 live QA findings (`#153`–`#157`) discovered in the `v0.9.2` Dynamic Power feature, plus stabilizes the `watcher_tests::reports_a_save_once_and_soon` timing flake.

---

## §0. Shared Wire Contract Additions (Locked)

Two additive optional fields (both with `#[serde(default, skip_serializing_if = "Option::is_none")]`, zero wire break):

1. `DynamicPowerResult.time_window_ns` (`crates/openhighway-core/src/v092.rs` & `apps/desktop/ui/src/contracts/protocol.ts`):
   - `time_window_ns?: [number, number] | null` — effective `[start_ns, end_ns]` simulation window applied to VCD analysis (`None` / omitted when analyzing the full trace or SAIF).
2. `FingerprintResponse.dynamic_power_fingerprint` (`crates/openhighway-workspace/src/fingerprint.rs` & `apps/desktop/ui/src/contracts/protocol.ts`):
   - `dynamic_power_fingerprint?: string | null` — digital dynamic-power input fingerprint covering digital flow inputs **plus** the active backend/PDK's latest physical/synthesis checkpoint artifacts (`.odb` / routed or synth `.v` / `.spef` / `state_out.json`), so post-ECO netlist/parasitic mutations immediately mark persisted `DynamicPowerResult` outdated (`#154`).

---

## §1. Backend Scope (`feat/v093-power-polish-backend`)

Allowed paths: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, optional Backend Notes in `docs/V093_POLISH_CONTRACT.md`.
Protected paths (do NOT touch): `crates/openhighway-core/**`, `apps/desktop/ui/**`.

1. **`#153` — LibreLane `state_out.json` Non-Standard JSON (`Infinity` / `-Infinity` / `NaN`):**
   - LibreLane (Python `json.dump` with default `allow_nan=True`) can emit bare `Infinity`, `-Infinity`, or `NaN` values in `state_out.json` (e.g. unconstrained timing metrics), causing `serde_json::from_str` in `crates/openhighway-backend-librelane/src/dynamic_power.rs` to fail with `serialization error: expected value`.
   - Implement a string-aware JSON sanitizer that replaces unquoted `Infinity`, `-Infinity`, and `NaN` numeric literals with `null` before `serde_json::from_str` (do NOT alter strings containing `"Infinity"` or `"NaN"`). Audit any other `state_out.json` readers in `openhighway-backend-librelane` / `openhighway-reports` and share the sanitizer if exposed.
   - Add unit tests with realistic LibreLane `state_out.json` snippets containing `Infinity`, `-Infinity`, `NaN`, and quoted `"Infinity"` string values.

2. **`#154` — ECO-Aware `dynamic_power_fingerprint`:**
   - Implement `dynamic_power_fingerprint(workspace_root, project)` in `crates/openhighway-workspace/src/fingerprint.rs` and populate `FingerprintResponse.dynamic_power_fingerprint` in `fingerprint_now()`.
   - Include the digital `sources_fingerprint` plus a deterministic digest (content SHA-256 or fast metadata+hash consistent with `lec_fingerprint`) of the active backend/PDK's latest design artifacts used by dynamic power (e.g. `6_final.odb`, `6_final.v`, `6_final.spef`, `5_route.odb`, `1_synth.v` for ORFS; latest LibreLane `state_out.json` / routed `.odb` / `.nl.v` / `.spef` / synth `.nl.v`; on SSH targets, latest run ID as in `#148`).
   - Stamp `DynamicPowerResult.sources_fingerprint` with `dynamic_power_fingerprint` when analysis completes (and persist it in `power/dynamic_power.json`).
   - Add unit tests verifying that modifying the post-PnR netlist / ODB / SPEF (simulating an ECO) changes `dynamic_power_fingerprint` even when `.ohw` settings and RTL are unchanged.

3. **`#155` — Record Effective `time_window_ns` in `DynamicPowerResult`:**
   - Populate `DynamicPowerResult.time_window_ns` with the effective `[start_ns, end_ns]` window actually applied to VCD analysis (clamped to VCD end time if applicable, `None` for full trace or SAIF).
   - Also record the window cleanly in the text report (`power/dynamic_power.rpt`).

4. **`#156` — Warn on Very Low Activity Coverage (Mismatched VCD / Wrong Design):**
   - In addition to the existing `0%` warning, emit a clear warning in `DynamicPowerResult.warnings` whenever activity coverage is suspiciously low:
     - `toggle_coverage_pct < 5.0` (e.g. 2 of 65 nets = 3.1% when only `clk`/`rst` happen to share names with another design), **or**
     - `annotated_nets <= 2` when `total_nets >= 20`.
   - Message should clearly state the matched count & percentage (e.g. `"Very low activity coverage (2 of 65 nets, 3.1%) — verify that the VCD/SAIF file and DUT scope match this design; power and IR drop results are mostly vectorless estimates."`).
   - Note: Keep genuine small RTL simulations (~5–15% coverage, e.g. 39/719 = 5.4% on `asap7`) warning-free!

5. **`#157` (Backend) — Clear Pre-Check / Error When Final SPEF or Checkpoint Is Missing After Failed ECO:**
   - Before invoking OpenSTA/OpenROAD (and when interpreting OpenSTA exit failures), validate that the selected checkpoint's required files (netlist/ODB, SDC, and SPEF when expected by the stage) actually exist and are readable.
   - If a failed ECO or incomplete run left a missing final `.spef` (or broken `6_final` stage), either fall back cleanly to the last complete routed/synth stage with a warning OR return a clear, actionable `CoreError` explaining which file is missing (e.g. `"Final parasitics (6_final.spef) are missing — the previous finish/ECO run did not complete. Re-run routing/finish before running dynamic power."`) instead of surfacing a raw `exit code 2`.

6. **Test Flake Stabilization (`watcher_tests::reports_a_save_once_and_soon`):**
   - Inspect `crates/openhighway-workspace/src/watcher_tests.rs` (`reports_a_save_once_and_soon`) and remove/widen tight wall-clock sleep assumptions so it passes reliably even under heavy parallel CPU load without weakening the coalescing invariant.

---

## §2. Frontend Scope (`feat/v093-power-polish-ui`)

Allowed paths: `apps/desktop/ui/**` ONLY.
Protected paths (do NOT touch): `apps/desktop/ui/src/contracts/protocol.ts`, `apps/desktop/ui/src/WaveViewer.tsx`, core `Frame`/`Viewer` rendering in `apps/desktop/ui/src/Layout.tsx`, and any Rust/non-UI files.

1. **`#154` — Compare Against `dynamic_power_fingerprint`:**
   - Update `outdated` detection for `DynamicPowerResult` (in `App.tsx` / `runSnapshots.ts` / `powerModel.ts`) to compare `powerState.result.sources_fingerprint` against `fingerprints.dynamic_power_fingerprint ?? fingerprints.sources_fingerprint`.
   - Ensure `MockClient` computes a distinct `dynamic_power_fingerprint` that changes on ECO/run completion as well as settings/RTL edits so automated tests cover post-ECO staleness.

2. **`#155` — Display & Restore `time_window_ns` in Dynamic Power Panel:**
   - Display the analyzed simulation window clearly in the Dynamic Power result header/metadata: e.g. `Window 50–150 ns` when `result.time_window_ns` is present, or `Full trace` when omitted/null.
   - When loading/restoring a saved `DynamicPowerResult` on project open, keep the result's analyzed window clearly visible (and sync the window inputs if the user hasn't edited them yet, or show the analyzed window unambiguously next to the activity file & scope).
   - Update `MockClient.runDynamicPower` to echo back `req.time_window_ns ?? undefined` on `DynamicPowerResult`.

3. **`#156` — Surface Low Activity Coverage Clearly on KPI & IR Drop Status:**
   - When `toggle_coverage_pct != null && toggle_coverage_pct < 5` (or `annotated_nets != null && total_nets != null && total_nets >= 20 && annotated_nets <= 2`), highlight the Toggle Coverage metric in amber (`Low coverage`) and show a concise amber caveat next to the Dynamic IR Drop `Pass` badge (e.g. `Pass (low activity)`) so users do not mistake a mostly-vectorless run for validated dynamic signoff.

4. **`#157` (Frontend) — Missing VCD/FST Hint & Window-Average IR Drop Clarification:**
   - **No `.vcd` / `.saif` files found hint:** When the workspace activity-file picker finds zero `.vcd`/`.saif` files, display a clear inline helper note under the Activity File selector explaining that RTL simulations without `$dumpfile` save `.fst` waveforms, and dynamic power requires a `.vcd` or `.saif` file (e.g. add `$dumpfile("sim.vcd")` in the testbench or enter a `.vcd`/`.saif` path).
   - **Window-average IR drop label:** In the Dynamic IR Drop results section (and tooltip/subtitle), explicitly state that PDNSim reports **window-average IR drop** over the activity interval, not single-cycle instantaneous peak drop.

---

## §3. Verification Gates

### Backend Gate
1. `RUSTFLAGS="-D warnings" cargo test --workspace` (0 warnings, all tests passing; run `reports_a_save_once_and_soon` 10× consecutively to confirm zero flake)
2. `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` (0 warnings, all tests passing)
3. Real-EDA container verification:
   - LibreLane project with `Infinity` in `state_out.json` succeeds in `run_dynamic_power`.
   - ECO netlist edit changes `dynamic_power_fingerprint`.
   - Failed ECO missing `6_final.spef` produces a clear human-readable message (no bare `exit code 2`).
   - Low-coverage VCD (e.g. 2/65 nets) emits warning while normal RTL VCD (~10%) stays clean.

### Frontend Gate
1. `npm run typecheck` (0 errors)
2. `npm run build` (0 Vite chunk-size warnings)
3. `node --test tests/*.test.mjs` (all existing + new `v093` tests passing)
4. Full Chromium regression suite (all existing + `v093` checks for `#154`, `#155`, `#156`, `#157`), 0px overflow at 900/1280/1600px, 0 extra Layout renders, 0 case-insensitive filename collisions.

---

## §4. Backend Notes (`feat/v093-power-polish-backend`)

- **`#153`:** `parse_python_json` of `openhighway-workspace` is the only place that handles `Infinity`, `-Infinity` and `NaN`. All readers of `state_out.json`, `resolved.json` and `metrics.json` use it (power analysis, reports, netlist statistics, fingerprint). Valid JSON is parsed as it is.
- **`#154`:** `dynamic_power_fingerprint` hashes the content of the results, not their times. Digests of files from 1 MiB on are kept in memory by path, size and modification time, so that asking again after every edit costs a few milliseconds.
  - It also covers `.sdc` files, and for LibreLane only the `.spef` of the default corner, because that is the one that the analysis loads.
  - It is taken when the analysis starts. If a source is edited meanwhile, the result is outdated at once, as it should be.
  - *(Updated in v0.9.4 `#159`)* The persisted activity file content digest is now included in `dynamic_power_fingerprint`, so overwriting the same `.vcd`/`.saif` path marks saved power results outdated.
  - Results that v0.9.2 saved have the old `sources_fingerprint`, so they show as outdated until the next analysis.
- **`#155`:** The end of the window is that of the simulation if that is earlier: `50,99999` becomes `[50, 1020]` for a trace of 1020 ns. Both ends are multiples of the time scale of the VCD. The field is also absent if the installed OpenSTA ignored the window, which has its own warning.
- **`#156`:** The warning goes on after the text of §1 with the scope that was used and those that the file has. With 0 matched nets, only the earlier warning ("Nothing in scope …") is shown.
- **`#157`:** The analysis falls back to the latest stage that has all of its files, with one warning that names the missing file. It only fails, with a `CoreError::Config`, if no stage is complete.
  - ORFS: whether `6_final.spef` is expected is asked from `make` (`RCX_RULES`, `SKIP_DETAILED_ROUTE`), as the scripts of ORFS decide it. Platforms without extraction rules keep the final layout and the earlier warning.
  - A file that exists but cannot be read, such as a truncated `6_final.odb`, is recognized in the output of the tools and named instead of the exit code.
- **Watcher test:** Under load, the system may stop a thread for longer than the 150 ms in which changes are collected, which splits a burst into two reports. The test now needs 5 of at most 10 rounds with exactly one report. In every round, `n` reports must take at least `n` × 150 ms.

### Checked with real tools (OpenROAD of `openroad/orfs`, LibreLane 3 of `hpretl/iic-osic-tools`)

| Case | v0.9.2 | Now |
|---|---|---|
| LibreLane design without register-to-register paths (`Infinity` in 59 states) | `serialization error: expected value at line 68 column 58` | Power and IR drop of `signoff` |
| ORFS ECO that breaks the logic, so `6_final.spef` is missing | `the power analysis failed with exit code 2` | Power and IR drop of `route`, with a warning that names the file |
| LibreLane without the `.spef` of the default corner | — | Power of `route`, with the same warning |
| `6_final.odb` cut to 100 kB | `exit code 2: [ERROR ORD-0054] …` | Names the file and tells to run the flow again |
| ECO that resizes one cell (ORFS and LibreLane) | Result stays current | `dynamic_power_fingerprint` changes and `sources_fingerprint` does not, so the result is outdated |
| VCD of another design (1 of 485 and 1 of 857 nets) | No warning about the coverage | Warning with the counts |
| VCD of the own RTL (11.3 % and 6.4 % of the nets) | No warning | No warning |

Not checked: SSH targets, Slurm, Windows and macOS.

# OpenHIGHWAY v0.8.1 (Wave 1) Stabilization Contract

This contract locks the behavioral specifications, boundaries, and verification gates for **v0.8.1 (Wave 1 QA Hardening)**:
**Signoff Truthfulness, Container Lifecycle Safety, Multi-Project Workspace Isolation, and Critical UI Correctness.**

All existing JSON wire types in `crates/openhighway-core` and `apps/desktop/ui/src/contracts/protocol.ts` remain **100% backwards-compatible (zero breaking schema changes)**.

---

## 1. Signoff Truthfulness & Multi-Project Isolation (`Claude` — Rust Backend ONLY)

Target branch: `feat/v081-wave1-backend` (branched from `origin/main`).
Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §3 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Digital Simulation & Signoff Accuracy
1. **`P0-1` — Icarus Verilog `$error`/`$fatal` detection in `rtl_sim`:**
   - In `crates/openhighway-executor/src/rtl_sim.rs`, apply the same `$error` / `$fatal` / reported-failure detection (`outcome.reported`) already used by `regression/mod.rs` to direct `/api/sim/rtl` runs (including `post_synth` and `post_pnr` gate-level simulations where `simulator: "auto"` selects `iverilog`).
   - A testbench that emits `$error` and exits with status `0` via `$finish` MUST return `succeeded: false` with a clear `error` message (never `succeeded: true`).
2. **`P0-2` — Project-scoped TRR reports (no cross-project leakage into Tapeout ZIP):**
   - Store and resolve TRR reports per `project_id` (for example under `.openhighway-work/<project_id>/trr/` or `outputs/<project_id>/` and/or embedded project metadata verified on read).
   - `export_tapeout_package` MUST ONLY include a TRR report that belongs to the exact `project.id`, `backend_id`, and `pdk` being exported — never another project that merely shares the same `top_module`.
3. **`P1-1` — Strict `ready_for_tapeout` gate (updates `V060_CONTRACT.md` §4.1):**
   - `ready_for_tapeout` is `true` **only** when ALL of the following hold:
     - `Final GDSII` is `"pass"`.
     - Zero checklist items have status `"fail"`.
     - Required signoff checks (`DRC Clean`, `LVS Clean`, `Antenna Clean`, `Timing Signoff (STA)`, `Formal LEC`) are NOT `"missing"`.
     - No stale-RTL or stale-netlist `"warn"` is active (e.g., sources modified after PnR or LEC).
     - The project PDK is a manufacturable foundry PDK (non-foundry / educational PDKs such as `nangate45` and `asap7` MUST result in `ready_for_tapeout: false` with an explicit checklist item or warning explaining that the PDK is non-foundry).
   - Ensure Tapeout ZIP and TRR evaluate the exact same readiness rules so they never disagree on the same design state.
4. **`P1-7` — Analog-specific TRR checklist:**
   - When `generate_trr_report` runs on an `analog` domain project (or `spice` backend), evaluate an **Analog Signoff Checklist** (`PVT Corners`, `Operating Point (.op) Bias`, `Analog DRC (Magic)`, `Analog LVS (Netgen)`, `Post-Layout PEX`, `Monte Carlo Yield`) rather than Digital STA/IR/LEC/GDSII gates.
5. **`P0-3` — SRAM Formal LEC fixes (`lec.sh`):**
   - When loading macro Liberty files (including PDK SRAM `.lib` files) into Yosys in `crates/openhighway-executor/src/lec/lec.sh`, pass `-lib` (or filter/separate macro blackbox Liberty loading) so Yosys never fails with `bus interfaces are only supported in -lib mode`.
   - Handle unconnected macro outputs (e.g. `.dout0()` on dual-port 1rw1r SRAMs) cleanly as blackbox macro pins without triggering `No SAT model available for cell ...` or an empty 500 error reason. Always preserve stderr/diagnostics on failure so `500` errors never return an empty message.
6. **`P0-4` & `P1-34` — Hard-macro (SRAM) blackboxing in Post-ORFS LVS (`lvs.sh`):**
   - In `crates/openhighway-executor/src/lvs.sh`, treat registered hard macros (e.g. PDK SRAMs) as Netgen blackbox subcircuits (matching LibreLane's Netgen LVS approach) instead of flattening and comparing internal SRAM transistors.
   - Handle macro power/ground global pin conventions (e.g. `ihp-sg13g2` `VSS!` vs extracted `VSS`) cleanly.
   - Expected outcome: eliminates false-positive LVS failures on ORFS `gf180` (8,906 errors) and `ihp-sg13g2` (5 errors) SRAM designs and cuts `sky130` 1 kB SRAM LVS runtime from ~500 s down to a few seconds.
7. **`P0-5` — LibreLane `ihp-sg13g2` inverted-FF (`rst=1`) LEC register matching:**
   - Fix register pairing in `crates/openhighway-executor/src/lec/lec.sh` for flip-flops whose synthesis inverts storage (e.g. reset-to-1 registers on `ihp-sg13g2` where LibreLane drops the original Q net name to an internal `_0008_` wire), and fix mismatched count messages (e.g. `"6 of 5 registers"`).
8. **`P1-2` — ORFS multi-clock `fmax_mhz` reporting:**
   - In `crates/openhighway-backend-orfs/src/reports.rs`, when per-clock Fmax metrics (`finish__timing__fmax__clock:*`) exist for multiple clocks, report the **worst (minimum / bottleneck) clock Fmax** rather than the maximum across clocks so PPA Dashboard, Sweep Pareto, and TRR never overstate chip Fmax.

### 1.2 Analog SPICE & Monte Carlo Accuracy
9. **`P1-3` — Power calculation with ideal bias current sources (`devices.rs`):**
   - In `crates/openhighway-reports/src/devices.rs`, compute total circuit supply power from power-supply voltage sources (`V*` delivering power, `p < 0`) rather than summing `V` and `I` sources indiscriminately (where ideal bias current sinks subtract from true VDD power draw).
10. **`P1-4` — Fixed-VDD testbench corner voltage warning:**
    - When corner sweeps specify distinct supply voltages (e.g. `1.2 V / 1.5 V / 1.8 V`) but the netlist/testbench does not reference `{VDD}` / `VDD` parameter (hardcoded DC supply), emit a clear warning on the corner result / log so engineers are alerted that the supply sweep did not vary VDD.
11. **`P1-5` — `gf180mcuD` default nominal supply voltage:**
    - In `crates/openhighway-backend-spice/src/lib.rs`, default `gf180mcuD` nominal supply / corner voltages to **3.3 V** (`3.0 V / 3.3 V / 3.6 V`) instead of 1.8 V (`1.62–1.98 V`).
12. **`P1-6` — Monte Carlo yield when unspec'd or cancelled (`monte_carlo/mod.rs`):**
    - When no specification limits (`limit_min` / `limit_max`) are configured, do NOT report a misleading `100.0%` yield: set `overall_yield_pct = 0.0` (finite JSON number, never `NaN`) and populate `warning` with `"No specification limits configured; overall yield is not evaluated."`.
    - When a Monte Carlo run is cancelled before reaching `total_trials`, populate `warning` noting early cancellation (`"Cancelled after X of Y trials; yield reflects completed trials only."`) and compute yield only over evaluated trials with active specs (or `0.0` if no specs / 0 completed trials).

### 1.3 Container Lifecycle & Multi-Project Workspace Isolation
13. **`P0-8` — Orphan Docker container cleanup on server/desktop startup (`docker.rs`):**
    - On startup of `openhighway-server` / desktop backend, inspect running Docker containers matching the `openhighway-<pid>-*` naming prefix whose `<pid>` is no longer alive on the host (e.g. after `kill -9` / crash) and forcefully stop/remove them cleanly (`docker rm -f`), logging the cleanup count. Never touch containers belonging to another live `openhighway-server` PID.
14. **`P1-14` — Project-isolated RTL simulation working directory & waveforms:**
    - Execute `rtl_sim` inside a project-scoped working directory (e.g. `.openhighway-work/<project_id>/sim/`) rather than workspace root so relative `$dumpfile("...")` outputs from concurrent projects never collide or corrupt each other.
    - Clean up partial VCD/FST artifacts created in the run directory when a simulation is cancelled.
    - Scope `list_waveforms` for a project to that project's own outputs/work directory and project folder (not sibling projects' root VCDs).
15. **`P1-15` — Project-scoped testbench discovery (`inspect.rs`):**
    - In `crates/openhighway-rtl/src/inspect.rs`, restrict testbench discovery to the current project's `source_files`, `sim_files`, and own project directory — never auto-select testbenches from unrelated sibling directories in the workspace.
16. **`P1-16` & `P1-17` — Project-scoped Padring, SDC, and LVS default output paths:**
    - Scope default generated paths so two projects sharing the same `top_module` in one workspace never silently overwrite each other:
      - Padring (`padring/mod.rs`): default inside the project directory (`<project_dir>/padring`) or `.openhighway-work/<project_id>/padring` when not explicitly set via `output_dir`.
      - Generated SDC (`openhighway-rtl/src/sdc.rs`): default inside `<project_dir>/constraints/<top>.sdc` when the project lives in a subdirectory, or `constraints/<project_id>_<top>.sdc` at workspace root.
      - LVS report (`lvs.rs`): scope default report path by `project_id` (e.g. `.openhighway-work/<project_id>/lvs/<top>_lvs.rpt` or `outputs/<project_id>/<top>_lvs.rpt`).

---

## 2. Critical UI Safety, Recovery & Accuracy (`GPT` — Frontend UI ONLY)

Target branch: `feat/v081-wave1-ui` (branched from `origin/main`).
Strict ownership: `apps/desktop/ui/**` ONLY. **Never modify Rust files, `apps/desktop/ui/src/contracts/protocol.ts`, `Layout.tsx` core 0ms pan/zoom/Ruler rendering, or `WaveViewer.tsx` core canvas rendering.**

### 2.1 Critical P0 Fixes
1. **`P0-6` — Safe backend switching (`App.tsx` `switchBackend`):**
   - Never silently wipe `pdk` and `config` when switching backends (e.g. `SPICE → LibreLane → SPICE` in Mixed-Signal projects).
   - Map/preserve the active PDK across backends when compatible (e.g. `gf180mcuD` ↔ `gf180`, `sky130A` ↔ `sky130hd`, `ihp-sg13g2` ↔ `ihp-sg13g2`, or exact match in `next.supported_pdks`).
   - Cache per-backend `config` in component/workspace state (keyed by `project.id + backend_id`) so switching away and back restores prior settings cleanly; if incompatible settings must be reset or PDK must change, prompt/confirm with the user before discarding non-empty config!
2. **`P0-7` — Proxy disconnect propagation & active-job recovery after refresh:**
   - In `apps/desktop/ui/vite.config.ts`, configure the `/api` proxy (`server.proxy["/api"]` and `preview.proxy["/api"]`) with a `configure(proxy)` handler that destroys the upstream `proxyReq` when the browser client aborts/closes (`req.on("close", () => { if (!res.writableEnded) proxyReq.destroy(); })`), ensuring F5/tab close propagates cleanly to `openhighway-server`.
   - In `SimulationRunner.tsx`, `Cosim.tsx`, and LVS/LEC triggers: when a run request returns `409 Conflict` (indicating the backend already has an active run for this project, e.g. after a page reload), display a clear banner with an enabled **`Cancel Running Job`** button wired to the corresponding cancel API (`cancelRtlSim` / `cancelMixedSignalCosim` / `cancelLvs` / `cancelFormalLec`) so the user can always recover cleanly.

### 2.2 Critical P1 & High-Impact P2 Fixes
3. **`P1-6` — Honest Monte Carlo Yield display (`MonteCarlo.tsx`):**
   - Check whether any spec in `record.stats` defines `limit_min != null || limit_max != null`.
   - If NO spec limits exist, display **`N/A (No specs)`** instead of `100.0%` for Overall Yield and surface `record.warning` prominently.
   - If `record.cancelled` and `record.completed_trials < record.total_trials`, label yield clearly as **`Partial (X / Y trials)`** (warning badge, never a green 100% pass badge).
4. **`P1-8` — Accurate `Errors` log badge (`FlowPanels.tsx`):**
   - Only count log lines with `severity === "error"` in the `Errors` tab badge — do NOT count generic `severity === "stderr"` informational lines (such as ORFS `Elapsed time: ...` or Xschem `Sourcing ...` messages).
5. **`P1-27` — Analog Signoff `cell_name` input (`AnalogSignoff.tsx`, `useSignoff.ts`):**
   - Expose an optional **Layout Cell Name** input in the Analog Signoff (DRC/LVS & PEX) panel (default placeholder/hint derived from layout filename stem when `project.top_module` ends in `_tb`, or `project.top_module`), and pass `cell_name` in `AnalogVerifyRequest` and `AnalogPexRequest`.
6. **`P1-36` — Hide Digital Auto-Tune on Analog projects (`Sweep.tsx`):**
   - Hide (or disable with explanation) the Digital `Auto-Tune` tab when `project.domain === "analog"` or `project.backend_id === "spice"`, defaulting to the Parameter Sweep view so users cannot trigger guaranteed `400` errors.
7. **`P1-40` — Waveform Viewer long signal name overflow fix (`style.css`):**
   - Fix `.signal-tree` layout (`grid-template-columns: minmax(0, 1fr)`, `min-width: 0`, ellipsis truncation on signal names) so long SKY130 SPICE signal names (e.g. `m.x1.xm1.msky130_fd_pr__pfet_01v8#body`) never expand the sidebar or cover the search box and `Add All` button.
8. **`P2-1` — Clean `Cancelled` state instead of red `Error: cancelled`:**
   - Across LVS, Formal LEC, Co-Sim, Analog Verify, and PEX panels, detect cancellation responses/errors (`cancelled`) and render a neutral **`Cancelled`** status badge instead of a red `Error: cancelled` alert banner.
9. **`P2-22` — Suppress noisy `op-report` 404 before first OP run (`DeviceInspector.tsx`):**
   - Avoid firing unsolicited `POST /api/analog/op-report` calls when no SPICE/PVT run has produced results yet, and handle HTTP `404` as a clean empty state ("Run Operating Point / PVT to inspect device bias") rather than printing `Error: not found`.

---

## 3. Verification Gates
- **Backend (`Claude`):**
  - `RUSTFLAGS="-D warnings" cargo test --workspace`
  - `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
  - Live verification in Docker containers for `P0-1`..`P0-5`, `P0-8`, `P1-1`..`P1-7`, `P1-14`..`P1-17`, `P1-34`.
- **Frontend (`GPT`):**
  - `npm run typecheck && npm run build`
  - `node --test tests/*.test.mjs` (all existing + new Wave 1 unit tests)
  - Existing Chromium regression suites + new Wave 1 Chromium checks (0px horizontal overflow including long SKY130 signal names, 0 extra backend renders on Layout Ruler/Heatmap/Inspect, preserved 0ms pan/zoom).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be written strictly in **English**.

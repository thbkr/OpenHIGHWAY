# OpenHIGHWAY v0.8.3 (Wave 3) Formal LEC Deep Hardening & P2 Polish Contract

This contract locks the behavioral requirements, boundaries, and verification gates for **v0.8.3 (Wave 3)**:
**Formal LEC Deep Hardening (Signature Keypoint Matching + Local SEC Fallback), SKY130 Monte Carlo Statistical Fidelity, and Remaining Backend P2 QA Polish.**

All existing JSON wire types in `crates/openhighway-core` and `apps/desktop/ui/src/contracts/protocol.ts` remain **100% unchanged and backwards-compatible**.
Wave 3 UI P2 fixes (20 items) are already merged on `main` via PR #43 (`0ff7838`).

---

## 1. Formal LEC Deep Hardening (`Claude` — Rust / LEC Engine)

Target branch: `feat/v083-wave3-backend` (branched from `origin/main`).
Strict ownership: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, and optional §4 Backend Notes in this document. **Never modify `apps/desktop/ui/**` or break `crates/openhighway-core` wire types.**

### 1.1 Signature-Based Keypoint Matching (Solves `ethmac` Anonymous Memory-Output FFs)
- In `crates/openhighway-executor/src/lec/lec.sh`, when name-based register pairing leaves unmatched anonymous/renamed registers in `gold` and `gate` (such as Yosys `memory_map`-lowered registered read outputs in ORFS `ethmac`), run a **parallel random-vector simulation signature pass** (64–256 cycles of identical pseudo-random input stimuli on `gold` and `gate` after reset) to compute per-FF output signatures (including inverted `~sig` polarity!).
- Pair unmatched registers whose signatures uniquely match (with polarity tracked), and then feed those candidate pairs into the **exact same rigorous SAT proof (`equiv_make` + `equiv_induct`)** — **signatures ONLY propose candidate keypoints; they must NEVER declare equivalence without a formal SAT proof (zero False PASS risk!).**
- Verify on ORFS `ethmac` (and unit/synthetic registered-memory tests) that anonymous memory-output registers now pair and prove cleanly, AND verify that an injected functional bug still fails LEC!

### 1.2 Local Sequential Equivalence Checking (SEC) Fallback (Solves `1 << state` Recoded FSMs)
- When combinational equivalence (`equiv_induct` depth 1) proves the majority of registers/outputs but leaves a small set of unproven signals tied to a recoded FSM register (e.g. `1 << state` where `state` is both FSM-recoded and used in shift/arithmetic logic), extract the **unproven fan-in/fan-out cone** and run a bounded **local Sequential Equivalence Check (SEC)** fallback (e.g. `abc dsec` / `equiv_induct -seq` / `sat -seq` / `sby` PDR/IC3 if available in the container, with a bounded timeout such as 60–120 s) comparing the observable outputs / proven-boundary inputs of that cone across clock cycles!
- Keep strict soundness: only promote an unproven cone to `proven` when the sequential solver mathematically proves equivalence (never heuristically waive failures), and verify with both a real `1 << state` passing design AND a buggy `1 << state` design that MUST still fail!

---

## 2. SKY130 Monte Carlo Statistical Fidelity (`openhighway-backend-spice`)

- Following Wave 2's measurement (`V082_WAVE2_CONTRACT.md` §4.4) where `libs.tech/combined/sky130.lib.spice` runs ~3.2x faster for nominal/PVT corners but under-reports process-variation sigma (`0.17%` vs `0.86%`), select the model library by analysis purpose:
  - **Normal PVT / nominal corners**: keep using fast `libs.tech/combined/sky130.lib.spice` when available.
  - **Monte Carlo with process variation (`MonteCarloMode::Process` or `MonteCarloMode::Both`)**: automatically prefer the full statistical `libs.tech/ngspice/sky130.lib.spice` (falling back to `combined` only if `ngspice` is absent) and log clearly which model library was selected so statistical yield retains foundry-accurate sigma!

---

## 3. Remaining Backend P2 QA Fixes (`v0.8.0-qa-report.md` P2 Items)

Address ALL remaining backend P2 items cleanly:
1. **`P2-2` (`lec/mod.rs`, `apps/server/src/main.rs`):** Return HTTP `400` (not `500`) when a user-provided `netlist_path` is unreadable or invalid Verilog.
2. **`P2-3` (`lec/mod.rs`):** Running LEC with a custom user-selected `netlist_path` must NOT overwrite the project's canonical signoff proof (`lec_post_pnr.json`/`lec_post_synth.json` used by Tapeout/TRR) — write custom-netlist LEC results to a separate path (e.g. `lec_custom.rpt`/`.json`).
3. **`P2-8` (`openhighway-backend-orfs/src/reports.rs`):** Clarify/align instance count semantics (standard logic instances vs physical fill/tap cells, reporting logic cell count consistently or documenting/exposing fill/tap breakdown cleanly so Dashboard and Netlist Inspector don't contradict without explanation).
4. **`P2-11` (`openhighway-rtl/src/constraints/mod.rs`):** In SDC Audit for a single-clock design without a custom `.sdc`, populate `period_ns` from the project's configured default clock period (`clock_period_ns` / `CLOCK_PERIOD`, e.g. `10.0`) instead of `null`.
5. **`P2-12` (`openhighway-rtl/src/constraints/`):** Properly handle inline `#` comments inside Tcl commands (e.g. `set_clock_groups -asynchronous # -group ...` must NOT falsely pass as a complete clock-group constraint).
6. **`P2-13` (`openhighway-executor/src/rtl_sim.rs`):** Do NOT recommend `hpretl/iic-osic-tools` for Nangate45 gate-level simulation (since that image lacks Nangate45 cell models); explain accurately that Nangate45 gate models are unavailable in the bundled container images.
7. **`P2-14` (`openhighway-executor/src/regression/`):** Make sure the Coverage warning clearly distinguishes total project files vs compiled/executed files (and include unexecuted RTL files in the coverage warning or 0%-hit entries when line counts can be read cleanly).
8. **`P2-15` & `P2-16` (`openhighway-executor/src/rtl_sim.rs`, `rtl_sim.sh`):**
   - `P2-15`: Explicitly warn or fail fast with a clear explanation when running `ihp-sg13g2` gate-level simulation with `simulator: "verilator"` (Verilator ignores `specify` blocks in IHP PDK cells; recommend `iverilog`).
   - `P2-16`: Detect `X`-propagation failures in gate-level Icarus simulation output and add a clear diagnostic hint about uninitialized registers / reset-less memories (and/or optional zero-init guidance).
9. **`P2-32` (`openhighway-backend-librelane/src/floorplan.rs`):** Stop emitting the deprecated/unknown LibreLane key `PL_MACRO_HALO` (use the valid LibreLane 3 halo keys only so every stage stops printing `An unknown key 'PL_MACRO_HALO'`).
10. **`P2-33` (`openhighway-workspace/src/clean.rs`):** When `clean_project_work(project_id, keep_history = false)` runs (full clean), also remove `.openhighway-work/<project_id>-<tune_id>-*` Auto-Tuner trial directories so hundreds of MB don't leak permanently on disk (keep them only when `keep_history = true`).
11. **`P2-38` (`openhighway-viz-core/src/floorplan/padring/cells.rs`):** When targeting `ihp-sg13g2` and `bondpad_70x70` is absent in the PDK LEFs, emit an explicit warning in `PadringGenerateResponse.issues` (e.g. `missing_bondpad_cell`) instead of leaving it silent until OpenROAD logs.
12. **`P2-39` (`apps/server/src/*.rs`):** Return JSON `{ "error": "..." }` (not plain text) for Axum `422 Unprocessable Entity` JSON deserialization errors via a consistent JSON extractor/rejection handler.
13. **`P2-41` (`openhighway-waveform` raw parser):** Classify Co-Sim digital bridge signals (`v(dig_*)` / `dig_*` produced by `ngspice d_cosim`) cleanly so bus values (`dig_<port>`) are not mistaken for constant parameters and digital bridge signals support Edge Jump (`domain: digital` or proper digital classification where appropriate without breaking analog traces).
14. **`P2-42` (`openhighway-backend-spice`):** Emit a clear warning when the configured AC `output_node` does not exist in the simulated `.raw` file instead of succeeding silently with blank gain/phase margin.
15. **`P2-43` & `P2-44` (`openhighway-reports/src/devices.rs`):**
    - `P2-43`: Handle source/drain-swapped MOSFETs (`Id < 0` / inverted `Vds` in PEX views) accurately in operating-region classification instead of reporting `Vgs = 0, Id < 0` as `Saturation`.
    - `P2-44`: Align the Non-Saturation device count between the PVT Corner table and OP Inspector warnings (and avoid flagging intentional tied-off dummy transistors as active-bias failures).
16. **`P2-45` (`openhighway-executor/src/cosim/mod.rs`):** Format invalid `vdd_v <= 0` error messages cleanly (e.g. `"vdd_v must be positive (> 0 V)"`) instead of printing `f64::MIN_POSITIVE` with 300+ zeros.
17. **`P2-46` (`openhighway-executor/src/analog/package.rs`):** Scope default packaged macro output directory per project (or warn/avoid silently overwriting another project's `macros/<name>` when `output_dir` is omitted).
18. **`P2-47` (`openhighway-executor/src/analog/package.rs`):** When packaging a layout from a mismatched PDK, report a clear PDK/layer mismatch message instead of only `"the layout is empty"`.
19. **`P2-48` (`openhighway-backend-orfs`, `openhighway-backend-librelane`, `openhighway-viz-core`):** Honor `MacroReference.origin_um` as a fallback placement when no explicit `FloorplanPlan.macro_placements` entry exists for that macro (or emit a clear validation warning if set and ignored).
20. **`P2-49` (`openhighway-backend-spice/src/exec.rs` / `results.rs`):** When one analysis (e.g. `tran`) fails to converge after earlier analyses (`op`, `ac`) already completed and wrote valid results, preserve the completed `.op` / `.ac` results alongside the convergence error instead of discarding them.

---

## 4. Verification Gates
- `RUSTFLAGS="-D warnings" cargo test --workspace`
- `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
- Real container verification:
  - ORFS `ethmac` LEC PASS + injected bug FAIL (Signature Matching)
  - `1 << state` recoded FSM LEC PASS + injected bug FAIL (Local SEC Fallback)
  - SKY130 Monte Carlo `process` sigma vs `combined` PVT corner speed
  - Spot-check of key P2 fixes (422 JSON, custom netlist LEC isolation, `PL_MACRO_HALO` warning gone, Co-Sim `dig_*` signals, `clean_project_work(false)` removing trial dirs, `vdd_v = 0` clean error, swapped-S/D OP classification).
- **Language Policy:** All commits, PR titles/descriptions, docs, and code comments MUST be written strictly in **English**.

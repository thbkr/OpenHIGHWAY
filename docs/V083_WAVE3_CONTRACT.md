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

---

## 5. Backend Notes

What the items of sections 1 to 3 do not tell, and where the tools needed something else than planned. Checked with ORFS (Yosys 0.68, OpenSTA) in `openroad/orfs`, and with LibreLane 3.1, Yosys 0.71, Verilator 5.054, Icarus Verilog and ngspice 47 in `hpretl/iic-osic-tools`. No route, command or type has changed.

### 5.1 LEC
- **Order of the proofs:** registers with the same name are compared first. The rest are paired by their values (see below), then by induction, and what is still open is proven over time. Every pair has to pass a proof, whoever has proposed it.
- **Pairs by value (§1.1):** both designs are simulated with the same random inputs after a reset, 64 patterns at a time, with unknown values as a third state. Registers whose values are the same in every cycle, or always the opposite, are candidates. If several registers cannot be told apart, the equivalence classes of ABC decide. The registers that ORFS makes from the memory outputs of `ethmac` are found this way: 10,553 of 10,553 signals are proven in 73 s. v0.8.2 left 146 open after 598 s.
- **Recoded state machines (§1.2):** what is left after the combinational proof goes to PDR of ABC, together with the logic in front of it, for at most 120 s. It starts from the state after a reset, so that these signals are proven for all cycles after a reset, but not for states that cannot be reached. The message and the report say so, and name the signals and the reset. A design without a reset has no such proof, and its signals stay open.
- **New checks:** a register of the netlist whose clock is none of the RTL, for example because of a wrong clock pin, fails even if the values agree. So does a loop of logic that only the netlist has. Before, both could be hidden by names that agree.
- **Which files (`P2-3`):** a comparison with a netlist that someone chose goes to `lec/lec_custom.rpt` and `lec/lec_custom.json`. The tapeout and the TRR only read `lec_post_synth` and `lec_post_pnr`.
- **Errors (`P2-2`):** a chosen netlist that is missing, cannot be opened, or that Yosys cannot read is a `400`. If Yosys cannot read the netlist of the flow, it is still a result with `succeeded: false`, since the request has no mistake.
- **Known limits:** a register whose value never matters can be reported as a difference, which is a false FAIL. Of 84 netlists with one changed gate or pin each, 73 behave differently or are invalid, and none of them passed. The other 11 do the same as before, and one of these failed.

### 5.2 Models for Monte Carlo analyses (§2)
- `process` and `both` use `libs.tech/ngspice` if the PDK has it. `mismatch` and all corners use `libs.tech/combined`. The log of the run names the library, and there is a warning if `process` or `both` has to use the combined one.
- Five-transistor amplifier on sky130A, `process`, 60 trials: the sigma of the bandwidth is 0.84 % instead of 0.32 %, and that of the DC gain is 1.40 % instead of 0.49 %. Three corners of the same circuit take 4.7 s with the combined library, and 13 to 18 s with the full one, so trials take about three times as long as well.

### 5.3 Analog and mixed signal
- **Analyses that do not converge (`P2-49`):** the results of the analyses before are kept, with the error next to them. The corner has `passed: false`, and its node is `failed`.
- **Output node (`P2-42`):** there is a warning if the AC output node is not in the `.raw` file.
- **Regions of transistors (`P2-43`, `P2-44`):** if the voltage says that source and drain are swapped, they are taken the other way around. A transistor whose terminals are tied together is `unknown`, and is not counted as one that is not in saturation. The table of corners and the operating points use the same function.
- **Signals of a co-simulation (`P2-41`):** the viewer recognizes these files by their title. `dig_*` signals have two states, or are unknown at half of the range, and buses have their value. They are digital signals of the kind `wire`, so that the steps from edge to edge work. If the circuit itself has nodes with that prefix, `dig2_` is used instead.
- **Supply (`P2-45`):** has to be above 0 V, and at most 1000 V.
- **Packaged macros (`P2-46`):** go to `<project directory>/macros/<name>/`, or to `macros/<project>_<name>/` if the project has no directory of its own. If the request names a directory with files of another project, or with files that someone wrote by hand, these get the extension `.bak`, and there is a warning. The comment at `output_dir` in `openhighway-core` still has the old place.
- **Another PDK (`P2-47`):** packaging, DRC, LVS and extraction compare the layers of the layout with those of the PDK. If hardly any of them exist there, the message names the PDK that they fit.

### 5.4 Digital flow
- **Instance counts (`P2-8`):** `instance_count` has the cells of the logic, including buffers that place and route adds, and no fill, tap, antenna and end cap cells. `RunMetrics.extra.instance_counts` has all of them as `{ total, logic, physical: { fill_cell, tap_cell, … } }`, and the log, the CLI and the TRR show them. The Netlist Inspector still shows the netlist of the synthesis, so that the difference is the buffers. Before the last stage, ORFS does not tell the classes, and the tap cells are taken from the log of the floorplan.
- **Constraints (`P2-11`, `P2-12`):** without an SDC file, the audit shows the clock that the flow would make, with 10 ns if the project has no period. A `#` that does not begin a command is an argument for OpenSTA. `set_clock_groups` and `set_false_path` go on with a warning and without what follows, and all other commands end the script. The audit reports `misplaced_comment` accordingly, `broken_command` if a line begins with an option, and `incomplete_clock_groups` without `-group` or without the kind of groups.
- **Gate-level simulation (`P2-13`, `P2-15`, `P2-16`):** Verilator is refused before it compiles if the models of the used flip-flops get their clock from a `specify` block. This is the case for ihp-sg13g2, and also for asap7. `auto` does not fall back to it either. The hint for unknown values is only added to simulations of a netlist that have failed, and only if a value with `x` is in the output. For nangate45 and sky130hs, no image is recommended, since none has the models.
- **Coverage (`P2-14`):** files that no test uses are in the list with 0 % and without a number of lines, since only Verilator knows what there is to cover. They are not in the totals. The warning says how many files the totals are about.
- **Origins of macros (`P2-48`):** `origin_um` is used if the floorplan has no place for the macro, the RTL has exactly one instance of it, and no setting of the backend places it. Otherwise there is a warning (`macro_origin_ignored`), in Preflight and in the log of the run. The preview of the configuration does not have these places.
- **Pads (`P2-38`):** the warning `missing_bondpad_cell` is for LibreLane only, since the platform of ORFS has the cell.
- **Cleaning (`P2-33`):** the directories of tuner trials are found by the exact name of the project, so that those of a project with a longer name stay. The directories of sweeps are kept as before.
- **Errors of the server (`P2-39`):** everything that axum refuses itself is JSON now, with the same status as before (`400`, `413`, `415`, `422`).

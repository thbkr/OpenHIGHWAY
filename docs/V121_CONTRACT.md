# OpenHIGHWAY v1.2.1 Contract — Signoff Trust & Deep Hardening

**Scope:** Eliminate false-clean verification holes in the built-in CDC and SDC auditors, upgrade Run Diff's seed-noise band to a statistically sound prediction interval, add real-Yosys CI verification, and clearly separate external signoff engines from built-in advisory pre-checks across CLI, TRR, README, and Desktop UI.

**Compatibility:** All wire/schema additions in `crates/openhighway-core` and `apps/desktop/ui/src/contracts/protocol.ts` are strictly additive (`#[serde(default)]` / optional in TypeScript). No existing HTTP routes, Tauri commands, or CLI subcommand signatures change.

---

## 1. Shared Type Additions (`openhighway-core` & `protocol.ts`)

### 1.1 `CdcAuditResponse` (`crates/openhighway-core/src/v070.rs`)
```rust
#[serde(default)]
pub incomplete: bool,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub coverage_note: Option<String>,
```
- **Fail-closed invariant:** Whenever `incomplete == true`, `passed` MUST be `false`.
- `incomplete` MUST be set to `true` whenever full register/crossing visibility could not be achieved, including:
  1. One or more missing non-macro, non-PDK submodules (`!missing.is_empty()`).
  2. One or more unexpanded register-like or function-like macros inside module bodies (e.g., `` `FF(...) ``, `` `FFL(...) ``, `` `FLOP(...) ``, `` `REG(...) ``) that could hide registers or sequential assignments.
  3. Elaboration truncation (`is_too_large` / depth or node limit hit).
- `coverage_note` MUST be populated on every `cdc_audit` response:
  - When `engine == "rust_structural"`: explain that this is an advisory RTL structural pre-check without a synthesized netlist (latches, unexpanded macros, and post-synthesis clock/reset gating require a synthesized Yosys netlist or dedicated formal CDC signoff tool).
  - When `engine == "yosys_netlist"`: explain that this is an advisory structural CDC/RDC check over the synthesized Yosys netlist and not a replacement for dedicated formal CDC signoff.

### 1.2 `SdcAuditResponse` (`crates/openhighway-core/src/v070.rs`)
```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub coverage_note: Option<String>,
```
- `coverage_note` MUST be populated on every `audit_constraints` response explaining that this is an advisory static SDC completeness and hazard pre-check and final timing closure must be verified in OpenSTA.

### 1.3 `SeedNoiseEstimate` (`crates/openhighway-core/src/v120.rs`)
```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub method: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub confidence_pct: Option<f64>,
```
- `method`: `"student_t_95"`
- `confidence_pct`: `95.0`

---

## 2. CDC Auditor Hardening (`crates/openhighway-rtl/src/cdc/**`)

1. **Remove ALL name-based Gray-code heuristics (CRITICAL):**
   - Delete the `["gray", "grey"]` identifier check in `crates/openhighway-rtl/src/cdc/rules.rs` (`is_gray`).
   - Delete the `name.contains("gray") && !name.contains("gray2")` function-name heuristic in `crates/openhighway-rtl/src/cdc/structural.rs`.
   - Gray-code exemption MUST rely strictly on structural Gray encoding verification (`x ^ (x >> 1)` in both `cdc/netlist.rs` and `cdc/structural.rs`; support bit-sliced `$_XOR_` / `$xor` structures produced by Yosys as well as word-level `$xor` so legitimate Gray counters pass without relying on identifier names).
2. **Fail-closed on unexpanded macros & elaboration truncation:**
   - Detect unexpanded register/sequential macros (e.g., `` `FF(...) ``, `` `FFL(...) ``, `` `FFARN(...) ``, `` `FLOP(...) ``, `` `REG(...) ``) as well as any unexpanded function-like macro invoked at module-item / statement level that cannot be proven combinational-only.
   - Set `incomplete = true`, `passed = false`, and emit a warning naming the unexpanded macro(s).
   - Also set `incomplete = true`, `passed = false` when `elaborator.is_too_large` is triggered.
3. **TRR & Tapeout Checklist (`crates/openhighway-executor/src/tapeout/audits.rs` & `trr/sections.rs`):**
   - When `audit.incomplete == true`, `judge_crossings` MUST return `Status::Fail` and include the incompleteness warning (missing modules, unexpanded macros, or truncation) in the detail string so `ready_for_tapeout` cannot turn `true`.
   - Label the CDC/RDC and SDC audit checklist items/sections clearly as advisory pre-checks in TRR HTML while preserving their fail-closed gate behavior.
4. **Mandatory Regression Tests:**
   - An ordinary binary counter named `gray_ptr` (and `grey_cnt`) synchronized bit-by-bit across clock domains MUST fail (`passed == false`, `cdc_unsync_multi_bit`) on both `rust_structural` and `yosys_netlist`.
   - A genuine `bin ^ (bin >> 1)` Gray-encoded pointer with a neutral name (e.g. `wptr_encoded`, no `"gray"`/`"grey"` substring) MUST pass on both `rust_structural` and `yosys_netlist`.
   - A design instantiating an unexpanded `` `FF(...) `` macro MUST return `incomplete == true`, `passed == false`, and name the macro in `warnings`, and MUST fail the TRR/Tapeout checklist.

---

## 3. SDC Dangerous-Constraint Detection (`crates/openhighway-rtl/src/constraints/**`)

In addition to existing missing-constraint checks, `audit_constraints` MUST detect hazardous constraints that silently mask timing paths.

### 3.1 Standardized Issue Codes & Severities

| `SdcAuditIssue.code` | Severity | Fails `passed`? | Trigger Condition |
| :--- | :--- | :---: | :--- |
| `overbroad_false_path` | `Error` | **Yes** | Blanket or intra-domain `set_false_path`: (a) no `-from`/`-to`/`-through` qualifiers; (b) `-from` or `-to` targets `[all_clocks]` (with ≥1 clock), `*`, or `[all_registers]` without a narrow counterpart; (c) `-from [get_clocks A] -to [get_clocks A]` (same clock to itself); (d) `-from [get_clocks X]` or `-to [get_clocks X]` with neither opposite endpoint nor `-through` (cuts intra-domain paths of `X`); (e) `-from [all_inputs]` paired with `-to [all_outputs]` or unqualified when data ports exist. |
| `disabled_timing_arc` | `Error` | **Yes** | Any `set_disable_timing` command. |
| `self_exclusive_clock_group` | `Error` | **Yes** | `set_clock_groups` placing the same clock in multiple exclusive groups, or placing a generated clock and its master clock in separate mutually exclusive groups. |
| `clock_overwritten` | `Warning` | No | `create_clock` or `create_generated_clock` overwriting an existing clock on the same port/pin or clock name without `-add`. |
| `unbalanced_multicycle` | `Warning` | No | `set_multicycle_path` with setup multiplier `> 1` (explicit `-setup` or default setup) without a matching `-hold` adjustment on the same scope, or blanket wildcard (`*`, `[all_clocks]`, `[all_registers]`). |
| `case_analysis_present` | `Warning` | No | Any `set_case_analysis` command (note pinned port/pin/value; call out explicitly if targeting a clock port). |
| `suspicious_delay_value` | `Warning` | No | `set_input_delay`/`set_output_delay` whose magnitude exceeds the referenced clock's period, or `set_max_delay` with value `<= 0`. |

### 3.2 Non-False-Positive Guarantees
Legitimate narrow constraints MUST continue to pass with `passed == true` and zero `overbroad_false_path` errors:
- `set_false_path -from [get_ports rst_n]` (single reset/async port)
- `set_false_path -from [get_clocks clk_a] -to [get_clocks clk_b]` (distinct clocks `clk_a != clk_b`)
- `set_false_path -from [get_pins u_sync/src_reg/Q] -to [get_pins u_sync/ff1/D]`
- `set_false_path -from [get_ports cfg_mode] -to [get_ports cfg_ack]`
- Starter SDC generated by `generate_starter_sdc` MUST pass `audit_constraints` with 0 errors.

---

## 4. Run Diff Statistical Seed-Noise Band (`crates/openhighway-reports/src/run_diff/noise.rs`)

Replace the narrow half-range heuristic `(max - min) / 2.0` (which misclassifies ~50% of pure-seed pairs at `N = 3`) with a two-sided **95% Student-t prediction interval for the difference of two independent runs**, floored by the observed full range:

- Given `N >= 3` finite values `x_1, ..., x_N`:
  - Mean `mu = sum(x_i) / N`
  - Sample standard deviation `s = sqrt( sum((x_i - mu)^2) / (N - 1) )`
  - Observed full range `R = max - min`
  - If `R == 0.0` (exact deterministic equality across distinct seeds, e.g. fixed `DIE_AREA`), `band = 0.0`.
  - Otherwise `band = max(R, t_{0.975, N-1} * sqrt(2) * s)`, where `t_{0.975, df}` is the exact two-sided 95% Student-t critical value (lookup table for `df = 1..=30`, standard large-`df` approximation / `1.96` beyond `df = 30`).
- Populate `method: Some("student_t_95".into())` and `confidence_pct: Some(95.0)`.
- When `sample_count < 5`, append a brief warning in `RunDiffResponse.warnings` noting that `N` seed-only runs yield a wide 95% interval and recommending 5+ seed runs to tighten the band.

---

## 5. Real-Yosys CI Coverage (`.github/workflows/ci.yml` & `crates/openhighway-executor/tests/signoff/**`)

1. Add a shared test helper for `real_yosys_*` tests that:
   - Checks `yosys -V` availability and minimum supported version/features (e.g. `>= 0.45` or probing required commands such as `write_rtlil -readable` / `equiv_opt` so older distro Yosys 0.33 skips cleanly locally with a clear message instead of failing spuriously).
   - When `OPENHIGHWAY_REQUIRE_REAL_YOSYS=1` is set in the environment, **panics (FAILS)** if `yosys` is missing or too old — never silently skips!
2. Add a dedicated CI job (`real-yosys-signoff`) in `.github/workflows/ci.yml` running on modern Yosys with `OPENHIGHWAY_REQUIRE_REAL_YOSYS=1` that executes all `real_yosys_*` tests in `openhighway-executor` (and any real-Yosys CDC tests in `openhighway-rtl`).

---

## 6. Trust Matrix & Server Security Documentation (`README.md`)

- Add a **Verification Trust Matrix** table in `README.md` distinguishing:
  - **External Signoff Engines:** OpenSTA (timing/power), Magic & KLayout (DRC), Netgen (LVS), Yosys/Kepler (Formal LEC), Verilator & Icarus Verilog (RTL simulation), ngspice (analog SPICE simulation).
  - **Built-in Advisory Pre-Checks:** Structural/netlist CDC & RDC audit, static SDC completeness & hazard audit, 3D via-pillar geometry heuristic, Run Diff empirical seed-noise band.
- Add an explicit **Server Security & Remote Access** note in `README.md`: `openhighway-server` binds to `127.0.0.1` by default and has **no built-in authentication**; remote access MUST use SSH port forwarding (`ssh -L 7420:127.0.0.1:7420 user@host`) and must never be exposed directly on untrusted networks.

---

## 7. Desktop UI Updates (`apps/desktop/ui/src/**`)

1. **`Audits.tsx`:**
   - Render `"Incomplete"` badge driven primarily by `data.incomplete === true` (falling back to the legacy warning-text regex only when `data.incomplete === undefined`).
   - Show an `"Advisory"` pill alongside the engine badge in CDC/RDC Audit and next to the status badge in SDC Constraint Audit.
   - Render `data.coverage_note` in subtle muted text when present.
   - Keep zero horizontal overflow across 900/1280/1440/1600 px widths.
2. **`RunDiffPanel.tsx`:**
   - When `noise.confidence_pct` is present, show e.g. `95% seed noise band (N={sample_count}, advisory)` (or `Seed noise band (N={sample_count}, advisory)` if absent).
   - Update helper text to clearly explain that this is an empirical advisory threshold from `N` seed-only runs, and when `sample_count < 5`, note that 5+ seed runs tighten the band.
3. **`TrrReport.tsx`:**
   - Show a concise one-line trust note distinguishing external signoff engines (OpenSTA, Magic/KLayout, Netgen, Yosys LEC) from built-in advisory pre-checks (CDC/RDC, SDC).
4. **Mocks & Tests:**
   - Update `mockSignoff.ts`, `mockRunDiff.ts`, unit tests, and Chromium regression tests to cover `incomplete: true`, `coverage_note`, `overbroad_false_path` error rendering, and `student_t_95` / `confidence_pct: 95` seed-noise display.

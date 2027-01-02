# OpenHIGHWAY v1.0.0 Wave 2 Contract — Engineering Correctness & Core Workflows

> **Status:** Contract locked on `main` (Wave 2 of 3 pre-`v1.0.0` stabilization waves following real macOS M1 Pro & Windows 11 QA).
> **Scope:** Resolves 8 high-priority engineering-accuracy and core-workflow bugs (`#M14`, `#M16`, `#M17`, `#M20`, `#M21`, `#M26`, `#W11`, `#W12`, `#W13`, `#W19`, `#W21`, `#W22`).

---

## §0. Shared Wire Contract Addition (Locked)

Two additive optional fields on existing waveform query structs (`crates/openhighway-core/src/v03.rs` & `apps/desktop/ui/src/contracts/protocol.ts`, zero wire break):

1. `WaveformQueryRequest.cursor_x`:
   - Rust: `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub cursor_x: Vec<f64>`
   - TypeScript: `cursor_x?: number[]`
   - Optional exact X timestamps (e.g. `[cursor_a, cursor_b]`, clamped/limited to at most 8 cursors by backend) evaluated against the **full-resolution** trace rather than pixel-downsampled buckets (`#M16`).
2. `WaveformQueryResponse.cursor_values`:
   - Rust: `#[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")] pub cursor_values: std::collections::BTreeMap<String, Vec<Option<String>>>`
   - TypeScript: `cursor_values?: Record<string, (string | null)[]>`
   - Keyed by `signal_id`; each `Vec` has the exact same length and order as `req.cursor_x`:
     - **Digital signal:** canonical logic/bit string (`"0"`, `"1"`, `"x"`, `"z"`, `"01011010"`) active at `x` (last transition with `t <= x`), or `None` if `x` is before the first transition (or non-finite).
     - **Analog signal:** exact decimal string (`v.to_string()`) linearly interpolated (or nearest/step sample) at `x` from the full-resolution `(x, y)` arrays, or `None` if outside `[first_x, last_x]` or non-finite.
   - Omitted (`{}` skipped) when `req.cursor_x` is empty.

3. Tauri desktop command `save_exported_text` (`apps/desktop/src-tauri`, desktop-only — NOT exposed on HTTP server, `#M17`):
   - Signature: `#[tauri::command(rename_all = "snake_case")] pub async fn save_exported_text(path: String, content: String) -> Answer<()>`
   - Called from UI ONLY with a path returned by `@tauri-apps/plugin-dialog`'s `save(...)` dialog, writing UTF-8 text atomically to `path` (creating parent dir if needed, refusing empty paths) so Save Log and Export `project.json` never use `<a download>` in Tauri, never hang on macOS Downloads permission, and report the exact saved path only after completion.

---

## §1. Backend Scope (`feat/v100-w2-correctness-backend`)

Allowed paths: `crates/**`, `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`, optional Backend Notes in `docs/V100_W2_CONTRACT.md`.
Protected paths (do NOT touch): `crates/openhighway-core/**`, `apps/desktop/ui/**`.

1. **`#M16` — Exact Full-Resolution Waveform Cursor Lookup (`crates/openhighway-waveform/`):**
   - In `trace.rs`, add $O(\log N)$ `DigitalTrace::value_at(&self, x: f64) -> Option<String>` (binary search for last transition with `t <= x`) and `AnalogTrace::value_at(&self, x: f64) -> Option<f64>` (binary search + linear interpolation between bracketing samples, returning `None` outside trace bounds or for non-finite `x`).
   - In `document.rs::query`, when `!req.cursor_x.is_empty()` (rejecting `cursor_x.len() > 16` or non-finite with `CoreError::Config` or `None` cleanly), evaluate `cursor_values` for every queried `signal_id` against the full-resolution `Trace` in parallel with `query`.
   - Add unit tests proving that on a dense multi-transition clock (`is_multi == true` at zoomed-out `max_buckets`), `cursor_values` returns the exact VCD/FST bit value (`"1"` vs `"0"`) at arbitrary timestamps inside a collapsed bucket, matching zoomed-in queries 100%.

2. **`#M14` — macOS Local Execution Homebrew `PATH` Discovery (`crates/openhighway-runtime/`):**
   - Problem: Finder/Dock-launched macOS apps inherit `/usr/bin:/bin:/usr/sbin:/sbin`, so Local execution fails to find `/opt/homebrew/bin/verilator`, `/opt/homebrew/bin/iverilog`, `/usr/local/bin/ngspice`, etc. even though `locate.rs` already adds Homebrew dirs for Docker & external viewers.
   - Fix: In `LocalRuntime` (`crates/openhighway-runtime/src/local.rs` / `locate.rs`), augment the spawned child process `PATH` on macOS (`#[cfg(target_os = "macos")]`) by appending `/opt/homebrew/bin` and `/usr/local/bin` (deduplicated, preserving any user-configured `tool_root` / existing `PATH` entries first). Add unit tests verifying Homebrew paths are appended cleanly without duplicating or overriding `tool_root`.

3. **`#M20` — Exclude Spec-Failing Points from Analog Sweep Pareto Frontier (`crates/openhighway-executor/src/pareto.rs`):**
   - Problem: Analog Sweep marks points that fail analog specs (e.g. `ugbw_hz < 3e5`, `phase_margin_deg < 55`) with the ★ Pareto-optimal star because `pareto.rs` only compares gain/power and ignores `spec_pass` / `specs_passed`.
   - Fix: When analog specs are configured and evaluated on sweep points, ONLY spec-passing points are eligible for Pareto-optimal marking (`is_pareto_optimal = true`). If zero points pass specs, mark none as Pareto-optimal (never award ★ to a spec-failing point!). Add unit tests verifying spec-failing points with higher gain/lower power are NOT marked Pareto-optimal while passing points are.

4. **`#W13 + #W21 + #M17 (Tauri)` — Consistent Padring LEC Staleness, `.oas` Layout Import & Native Text Export:**
   - **`#W13`:** Align `lec_fingerprint` (`crates/openhighway-workspace/src/fingerprint.rs`) and `tapeout/subject.rs` (`crates/openhighway-executor/src/tapeout/subject.rs`) so toggling I/O Padring (without regenerating netlists or changing RTL) produces the EXACT SAME LEC staleness verdict in Run Overview, TRR Report, and Tapeout ZIP (LEC proves RTL vs gate netlist; if Padring changes the generated wrapper/RTL read options, both must agree; if it does not alter RTL or netlist, neither should mark LEC outdated!). Add regression unit test.
   - **`#W21`:** In `crates/openhighway-workspace/src/macros.rs` (and any `is_layout` helper used by `create_project` / folder import), include `.oas` and `.oasis` alongside `.gds`, `.gdsii`, and `.mag` so Create New Project's Add Folder & Add File import `.oas` into `macros/` exactly as the UI advertises. Add unit tests covering folder & file import of `.oas` alongside `.gds`.
   - **`#M17` (Tauri command):** Register `save_exported_text(path: String, content: String) -> Answer<()>` in `apps/desktop/src-tauri/` (atomic write via temp file in same dir, rejecting blank paths, unit-tested in `src-tauri`).

---

## §2. Frontend Scope (`feat/v100-w2-correctness-ui`)

Allowed paths: `apps/desktop/ui/**` ONLY.
Protected paths (do NOT touch): `apps/desktop/ui/src/contracts/protocol.ts`, core `Frame`/`Viewer` canvas/camera/reprojection/Ruler rendering in `apps/desktop/ui/src/Layout.tsx`, and any Rust/non-UI files.
*(Note: `apps/desktop/ui/src/WaveViewer.tsx` and `apps/desktop/ui/src/waveformCanvas.ts` ARE explicitly in scope for `#M16` cursor accuracy and `#W22` Surfer button only — preserve all existing canvas pan/zoom/rendering performance!)*

1. **`#M16 + #M26` — Exact Zoomed-Out Waveform Cursors & Nominal Schematic Probe Ordering:**
   - **`#M16`:**
     - In `waveformCanvas.ts` / `WaveViewer.tsx`:
       - Fix `valueAt()` so any cursor falling inside a collapsed multi-transition digital bucket (`transition.is_multi`, not only `x === transition.x`!) NEVER displays a misleading single bit (`0`/`1`) from the bucket end — show `"≋"` until exact `cursor_values` are available.
       - Send `cursor_x: [a, b]` (or `[a]` when secondary cursor is off) on `queryWaveform` requests and trigger a lightweight debounced (~60 ms) cursor-value query when cursors move over any collapsed (`is_multi`) digital bucket or zoomed-out analog bucket, rendering the exact `cursor_values[signal_id][i]` formatted through `bus(...)` / `fmt(...) + unit`.
       - Update `mockWaveforms.ts` to populate `cursor_values` accurately when `req.cursor_x` is provided.
   - **`#M26`:**
     - In `apps/desktop/ui/src/schematicProbes.ts`, preserve the backend discovery priority order (`crates/openhighway-waveform/src/discover.rs` puts nominal corners like `tt_25c` BEFORE Monte Carlo `trial_*` waveforms!) instead of re-sorting all waveforms blindly by `modified_at` descending. `Plot v(net) in Waveforms` must prefer nominal corner waveforms over Monte Carlo trials. Add unit test proving a newer `mc/trial_10/tran.raw` does NOT beat an older nominal `tt_25c/tran.raw`.

2. **`#M17` — Native Tauri Save Dialog for Save Log & Export `project.json`:**
   - Problem: Using browser `<a download>` in Tauri triggers macOS Downloads permission stalls (4m19s freeze), prints `"Saved 1,262 lines"` before the file is actually saved, and never tells the user where the file went.
   - Fix in `apps/desktop/ui/src/projectFile.ts`, `FlowPanels.tsx`, and project export call sites:
     - Make `download(...)` / `exportProject(...)` async (`Promise<string | null>` returning the saved path/filename or `null` if cancelled):
       - In Tauri desktop runtime (`__TAURI_INTERNALS__` present), call `save({ defaultPath: name, filters })` from `@tauri-apps/plugin-dialog`; if the user cancels (`null`), return `null` without showing a success message; otherwise call `invoke("save_exported_text", { path, content: text })` and return `path`.
       - In browser/mock mode, keep the existing `<a download>` fallback and return `name`.
     - In `FlowPanels.tsx` (Save log) and `App.tsx` / `ProjectTools.tsx` (Export `project.json`), `await` the save result and display `"Saved to <path>"` (e.g. `"Saved 1,262 lines to <path>"` / `"Exported project.json to <path>"`) ONLY after the save completes (and show any write error cleanly).

3. **`#M20 + #M21` — Analog Sweep Spec-Aware Pareto & Screen-Space Floorplan Orientation:**
   - **`#M20`:** Update `apps/desktop/ui/src/pareto.ts` so analog sweep points with `specs_passed === false` (or failing specs) are never awarded ★ Pareto-optimal status.
   - **`#M21`:** Fix `orient()` in `apps/desktop/ui/src/floorplan.ts` so `Flip H` (horizontal flip across vertical screen axis), `Flip V` (vertical flip across horizontal screen axis), and `Rotate R` (90° clockwise on screen) compose in **screen space** (left-multiplication in $D_4$) from ALL 8 DEF orientations (`N, S, E, W, FN, FS, FE, FW`). Add exhaustive unit tests covering all 8 orientations × 3 actions = 24 transitions!

4. **`#W11 + #W12 + #W19 + #W22` — Cross-Project Macro Attach, Binary File Selection, OpenROAD GUI & Surfer:**
   - **`#W11`:** When `+ Attach <macro>` attaches a packaged macro whose files (`lef_path`, `gds_path`, `lib_path`, `blackbox_verilog_path`) live outside the current project's workspace (from another project), copy/import them into the current project's `macros/<name>/` directory via `importWorkspaceFiles` / `writeWorkspaceFile` (or existing macro import helper) instead of registering a broken relative path, AND record added `.bb.v` source additions in `undoStack.ts` so Undo removes both the macro and its auto-added `.bb.v` source!
   - **`#W12`:** In `Sources.tsx` (Project Folder Browser), clicking a binary file (e.g. `.gds`, `.oas`, `.odb`, `.png`) must select that file node cleanly and display a friendly non-text preview card (`"Binary file — Open in Layout"` / `"Reveal"`), NEVER failing silently and leaving the parent folder selected for accidental Trash deletion!
   - **`#W19`:** In `Layout.tsx::launch("openroad")`, when viewing a Run Result (`runs/<run_id>/6_final.gds`), resolve the matching `.odb` checkpoint (`6_final.odb` / latest stage `.odb`) before calling `openExternalViewer` so OpenROAD GUI opens cleanly instead of passing `.gds` and failing!
   - **`#W22`:** In `Layout.tsx::launch("surfer")`, resolve the latest project simulation waveform (`.vcd` / `.fst` / `.ghw` via `listWaveforms`) instead of passing the open `.gds`, AND add a compact `Open in Surfer` button in `WaveViewer.tsx` / Waveforms toolbar passing the active waveform directly!

---

## §3. Verification Gates

### Backend Gate
1. `RUSTFLAGS="-D warnings" cargo test --workspace` (0 warnings, all tests passing)
2. `RUSTFLAGS="-D warnings" cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` (0 warnings, all tests passing)

### Frontend Gate
1. `npm run typecheck` (0 errors)
2. `npm run build` (0 Vite chunk-size warnings)
3. `node --test tests/*.test.mjs` (all existing + new `v100w2` unit tests covering `#M16`, `#M26`, `#M20`, `#M21` all 24 D4 transitions, `#W11`, `#W12`, `#W19`, `#W22`)
4. Full Chromium regression suite (all existing + new `v100w2` checks), 0px overflow at 900/1280/1600px, 0 extra Layout renders, preserved pan/zoom reprojection, 0 case-insensitive filename collisions.

---

## §4. Backend Notes (`feat/v100-w2-correctness-backend`)

- **`#M16`:** At most 16 cursors are accepted (§1), not 8 (§0). Each distinct signal of the query has one entry, with one value for each cursor.
  - Digital: the value of the last transition up to there, so the last value also holds after the end of the trace. `null` before the first transition.
  - Analog: `null` outside of the samples. Where a signal jumps, it has two samples at one position, of which the later one counts. Numbers have as many digits as they need, without a unit, and no exponent.
- **`#M14`:** `/opt/homebrew/bin` and then `/usr/local/bin` are appended to the `PATH` of programs on Local targets. What is on the path already stays in front, and scripts put `tool_root` in front of all of it. Without any `PATH`, the one of macOS is used, so that `sh` is still found.
- **`#M20`:** A point takes part only if all of its corners have `passed`. Without specifications, a corner passes unless its simulation or a measurement failed. `openhighway sweep` prints `Best points: none` if there is no such point.
- **`#W13`:** The verdict of the TRR and the tapeout package needs the same fingerprint as the one of the UI, in addition to the digests of the netlist and the RTL.
  - The fingerprint of LEC has the wrapper `<top>_chip.v` instead of the padring plan, and only if ORFS builds it. LibreLane builds no padrings, so toggling one never makes LEC outdated there.
  - With ORFS, the padring adds a top module around the design, so toggling it makes LEC outdated in all three places, and toggling it back makes it current again. Moving pads does so after the next run, which writes the wrapper and the netlist.
  - Results from before v0.9.2 have no fingerprint, and those of projects with a padring plan have the old one. Both show as outdated once.
- **`#W21`:** `.gds`, `.gdsii`, `.oas`, `.oasis` and `.mag` are imported in any case of letters. A macro gets its layout from `.gds` and `.gdsii` files only, and `layout_path` of an analog circuit from `.gds` and `.mag` files only, because the tools behind them do not read OASIS.
- **`#M17`:** `save_exported_text` refuses blank and relative paths and directories. It writes to a hidden file next to the target, which then replaces it, so the permissions of the file stay, and a link still points to it.

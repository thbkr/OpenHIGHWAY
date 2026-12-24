# OpenHIGHWAY v0.3.4 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend APIs, execution semantics, and UI behaviors for **v0.3.4 (Docker Path Auto-Fallback, High-Speed Cached RTL Sim & Functional GLS, One-Click RTL Lint, Post-ORFS Magic+Netgen LVS, & Verdi/Surfer-Grade Waveforms UI)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v034.rs` (+ additive `#[serde(default)]` fields on `ProjectManifest.sim_profiles`, `RtlSimRequest.{sim_mode, build_profile, clean_build}`, and `RtlSimResult.{cache_hit, sim_mode_used}`), mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Docker & Tool Standard Path Auto-Fallback (Windows & macOS)

- In `crates/openhighway-runtime/src/docker.rs`:
  - Resolve `docker_bin` dynamically instead of hardcoding bare `"docker"`:
    1. First check if `docker` (or `docker.exe` on Windows) exists on the current process `PATH`.
    2. If missing on `#[cfg(windows)]`, probe standard Docker Desktop locations in order:
       - `%ProgramFiles%\Docker\Docker\resources\bin\docker.exe`
       - `C:\Program Files\Docker\Docker\resources\bin\docker.exe`
       - `%ProgramData%\DockerDesktop\version-bin\docker.exe`
       - `%LOCALAPPDATA%\Programs\Docker\Docker\resources\bin\docker.exe`
       - `%USERPROFILE%\.docker\bin\docker.exe`
    3. If missing on `#[cfg(target_os = "macos")]`, probe:
       - `/usr/local/bin/docker`
       - `/opt/homebrew/bin/docker`
       - `/Applications/Docker.app/Contents/Resources/bin/docker`
    4. Fall back to `"docker"` if none exist so the existing error message still guides installation.
  - Also apply the same `PATH` + standard fallback (`%SystemRoot%\System32\OpenSSH\ssh.exe` on Windows) for `ssh_bin` in `ssh.rs` if missing from `PATH`.
  - Keep `hide_console_window` on every background command!

---

## 2. High-Speed RTL Simulation, Build Cache, Functional GLS & Cancellation

### 2.1 New Endpoints

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Cancel running RTL/GLS simulation | `POST /api/sim/cancel/{project_id}` | `cancel_rtl_sim { projectId }` | `CancelSimResponse` |
| Find prev/next signal transition | `POST /api/waves/edge` (`WaveformEdgeRequest`) | `find_waveform_edge { req }` | `WaveformEdgeResponse` |

### 2.2 Speed Optimizations (`crates/openhighway-executor/src/rtl_sim.rs`)
1. **Single-Invocation Execution:** Combine environment/tool probe, build/run, and waveform discovery into a **single** shell/container invocation (eliminating 2 extra Docker container cold-starts per run on Windows/macOS).
2. **Content-Hash Build Cache (`cache_hit`):**
   - Compute a deterministic SHA-256 build key over: simulator (`verilator`/`iverilog`), `sim_mode`, `build_profile`, `top_module`, ordered compiled source file contents (plus included headers and auto-dump wrapper if injected).
   - **Exclude** runtime `plusargs` from the build key!
   - Store the compiled binary under `.openhighway-work/<project_id>/sim-cache/<build_key>/` (`obj/simv` for Verilator, `simv` for Icarus).
   - When `req.clean_build == false` and the cached binary exists: skip compilation completely, execute `simv $plusargs` directly, and set `result.cache_hit = true`!
   - Also keep `obj/` across edits when updating the same TB (or clean only when `clean_build == true`), pruning old cache entries beyond e.g. 8 entries per project to bound disk usage.
3. **Build Profiles (`SimBuildProfile`):**
   - `fast_debug` (default): pass `-CFLAGS "-O0"` to Verilator for 2–3× faster C++ compilation during interactive edit-compile-debug.
   - `fast_run`: pass `-O3` to Verilator for maximum throughput on long regressions.
   - Use `ccache` automatically if present on the target.
4. **FST Preference on Auto-Dump:** When OpenHIGHWAY injects the automatic `$dumpfile`/`$dumpvars` helper (TB does not call `$dumpvars` itself), prefer `.fst` (`--trace-fst` for Verilator / `vvp -fst` for Icarus) for 5–10× smaller/faster waveforms. When TB calls `$dumpfile(...)` directly, honor its filename unchanged.
5. **Cancellation & Real-Time Log Streaming:**
   - Track the active simulation's `CancellationToken` per `project_id` in `RunManager` so `cancel_rtl_sim` cleanly terminates the container/process group immediately.
   - Stream simulation stdout/stderr lines live via `AppEvent::LogBatch` (using synthetic `run_id` like `"sim-<project_id>"`, node `"sim"`) so the UI shows live `$display` / compile progress instead of a silent spinner.

### 2.3 Functional Gate-Level Simulation (`SimMode`)
- **`rtl` (default):** Compiles RTL design sources as before.
- **`post_synth`:** Replaces DUT RTL sources with the synthesized gate-level netlist (`1_2_yosys.v` / `1_synth.v` for ORFS, or LibreLane synthesized `.v`) + PDK standard-cell Verilog models (`primitives.v`, `sky130_fd_sc_hd.v`, `gf180mcu_fd_sc_mcu7t5v0.v`, `sg13g2_stdcell.v`, etc., discovered from `PDK_ROOT` / `/foss/pdks` / `/OpenROAD-flow-scripts`). Defines `-DFUNCTIONAL -DUNIT_DELAY=#0` (or equivalent non-timing functional defines) so standard-cell models simulate cleanly without SDF!
- **`post_pnr`:** Same as `post_synth`, using `6_final.v` (or LibreLane final `.nl.v` / `.pnl.v` with `-DUSE_POWER_PINS` handled safely if present).
- Always keeps package files (`*_pkg.sv`, `*.svh`) + `extra_sources` + `testbench_file` so the exact same SystemVerilog testbench compiles against the gate-level netlist!
- If the required netlist hasn't been generated yet or the PDK stdcell Verilog model isn't found on the target, return `RtlSimResult { succeeded: false, error: Some("<clear actionable message>"), .. }` (HTTP `200`).

### 2.4 Waveform Edge Search & Parameter Tagging (`crates/openhighway-waveform`)
- Tag VCD `parameter` variables as `SignalKind::Other` (never `Wire`/`Reg`) so UI can cleanly hide constants by default.
- Implement `find_waveform_edge(req)`: binary-search the full in-memory signal transitions for the strictly previous (`x < from_x`) or strictly next (`x > from_x`) transition on `signal_id`, returning `WaveformEdgeResponse { found, x, value }`. Works even when the target edge is far off-screen in large VCD/FST files!

---

## 3. One-Click RTL Lint (`verilator --lint-only`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Lint project RTL sources | `POST /api/rtl/lint` (`RtlLintRequest`) | `lint_rtl_project { req }` | `RtlLintResponse` |

### Semantics
- Runs `verilator --lint-only -Wall -Wno-DECLFILENAME --top-module <top>` (or `iverilog -g2012 -tnull` fallback if Verilator is absent) against `req.files` (or `project.source_files` when empty, excluding constraints/non-HDL, with package files ordered first and header include dirs `-I` added).
- Runs on `project.target` (switching ORFS Docker image to `hpretl/iic-osic-tools` just like `rtl_sim`, since `openroad/orfs` has no Verilator).
- Parses every `%Error` / `%Warning-<CODE>` line (`file:line:col: message`) into `RtlLintIssue` with workspace-relative `file_path`, 1-based `line`/`column`, uppercase `code` (`LATCH`, `WIDTH`, `MULTIDRIVEN`, `BLKSEQ`, `PINMISSING`, `UNUSED`, `SYNTAX`, etc.), `severity` (`Error` for `%Error`, `Warning` for `%Warning-*`), and optional source snippet.
- Returns `passed: error_count == 0`, sorted errors first, then high-value warnings (`LATCH`, `MULTIDRIVEN`, `BLKSEQ`, `PINMISSING`, `WIDTH`) before style/unused warnings.

---

## 4. One-Click Post-ORFS LVS (`Magic + Netgen`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run Magic + Netgen LVS | `POST /api/signoff/lvs` (`RunLvsRequest`) | `run_post_lvs { req }` | `LvsResult` |

### Semantics
- **PDK Mapping & Support Check:**
  - `sky130hd` / `sky130hs` / `sky130A` → `"sky130A"`
  - `gf180` / `gf180mcuD` → `"gf180mcuD"`
  - `ihp-sg13g2` → `"ihp-sg13g2"`
  - Educational/virtual PDKs (`nangate45`, `asap7`, unknown): return immediately with HTTP `200`, `LvsResult { supported: false, passed: false, pdk_mapped: None, error_count: 0, detail: "LVS requires foundry Magic/Netgen PDK techfiles (supported: sky130, gf180, ihp-sg13g2).", .. }`.
- **Execution Pipeline:**
  1. Locate `gds_path` (default: latest `6_final.gds` in `.openhighway-work/<project_id>/`). Return clear error if not found.
  2. Obtain power/ground-inclusive gate netlist:
     - If `netlist_path` is omitted and `6_final.odb` exists, first export `6_final_pwr.v` via OpenROAD (`read_db 6_final.odb; write_verilog -include_pwr_gnd 6_final_pwr.v`) so standard cells include `VPWR`/`VGND` power pins! Fall back to `6_final.v` if `.odb` is unavailable.
  3. Inside `hpretl/iic-osic-tools` (or Local/SSH target where `magic` & `netgen` exist):
     - Run headless `magic -dnull -noconsole -rcfile <pdk.magicrc>` to read `6_final.gds`, `extract all`, `ext2spice lvs`, `ext2spice -o <extracted.spice>`.
     - Run headless `netgen -batch lvs "<extracted.spice> <top>" "<source_netlist_with_stdcell_spice> <top>" <setup.tcl> <lvs.rpt>`.
  4. Parse `lvs.rpt` into `LvsResult`:
     - `passed`: true when Netgen reports `"Circuits match uniquely"` (and 0 errors/mismatches).
     - Extract `error_count`, `matched_nets`, `matched_devices`, and concrete `mismatches` (unmatched nets, pin mismatches, device count differences, property errors).
     - Copy `lvs.rpt` to `outputs/lvs/<top>_lvs.rpt` (returned in `report_path`) so the user can inspect the full report with one click.
     - Persist `lvs_errors = Some(result.error_count)` into the latest `RunRecord` in `.openhighway-work/<project_id>/runs.json` so the Overview `LVS` badge updates immediately and survives restart!

---

## 5. Verdi / Surfer-Grade Waveforms, Lint & LVS UI Rules (`GPT`)

1. **Transport Client (HTTP / Tauri IPC / Mock):**
   - `cancelRtlSim(projectId)` → `POST /api/sim/cancel/${enc(projectId)}` / `cancel_rtl_sim { projectId }`
   - `findWaveformEdge(req)` → `POST /api/waves/edge` / `find_waveform_edge { req }`
   - `lintRtlProject(req)` → `POST /api/rtl/lint` / `lint_rtl_project { req }`
   - `runPostLvs(req)` → `POST /api/signoff/lvs` / `run_post_lvs { req }`
2. **Inline Simulation Runner Bar + Wide 2-Column Setup Modal (`Waveforms.tsx`):**
   - Replace the cramped vertical modal flow with:
     - **Inline top simulation bar** in `Waveforms` tab: active TB selector dropdown, `SimMode` pill (`RTL` / `Post-Synth` / `Post-PnR`), quick `Plusargs` input, `▶ Run` / `↻ Re-run` button, `■ Cancel` button while running, `⚙ Configure` button, and build status badge (`Cached build` / `320 ms`).
     - **Wide 2-column `Configure Simulation` modal**: Left column = detected TB cards (DUT badge, legacy dimmed & sorted last, `$dumpfile`, clickable `+plusarg` chips) + Simulator / SimMode / BuildProfile (`Fast Debug -O0` vs `Fast Run -O3`) / Clean Build toggle; Right column = **Compile Sources Checklist** + **Live/Error Console** where clicking `file:line` errors jumps straight to `Sources` CodeMirror!
   - **AUTO-SELECT ON TB PICK (Critical Fix!):** Selecting a testbench MUST immediately auto-select its `recommended_sources` AND `recommended_helpers` (and restore saved `project.sim_profiles` entry if the user previously ran/saved this TB, saving updated settings back into `project.sim_profiles` on run!). Never silently reset `extras` to `[]` when the TB has `recommended_helpers`!
   - **Preserve Viewer State on Re-run:** When `Re-run` finishes and reloads the waveform, preserve the user's selected signal IDs (those still present in the new waveform), per-signal radix overrides, and camera zoom/cursor range!
3. **Verdi / Surfer-Style 2-Pane Signal Browser & Upgraded Waveform Canvas (`Waveforms.tsx` + `waveformCanvas.ts`):**
   - **2-Pane Left Sidebar:**
     - Top pane: **Module Hierarchy Tree** (collapsed by default except the primary DUT / top TB scope).
     - Bottom pane: **Signals in Selected Scope** with search filter, **"Hide parameters/constants" toggle (ON by default — filters `*_pkg` scopes and `SignalKind::Other` constants)**, and `Add All` button.
   - **Smart Default Initial Signals:** Never auto-pick `*_pkg` parameters on first load! Prioritize `clk`/`clock`, `rst`/`rst_n`, and non-constant signals in the primary DUT scope (falling back to top TB non-constant signals).
   - **Canvas Debugging Upgrades:**
     - **Remove 12-signal `Page` dropdown** → natural smooth vertical scroll over all added signals.
     - **X / Z Color Highlighting:** Render `x`/`X` values in **red (`#f87171`)** and `z`/`Z` values in **amber/orange (`#fbbf24`)** (both single-bit and multi-bit buses!).
     - **Per-signal Controls:** Inline radix override (`Hex`/`Bin`/`Dec`/`Signed`) per signal, reorder (`↑`/`↓`), and remove (`×`) button; cleaner `Signal | @A | @B | Trace` gutter layout so names and A/B values never collide.
     - **Edge Jump & Zoom Toolbar:** `← Prev Edge` / `Next Edge →` buttons (and keyboard `Left`/`Right` or `[`/`]` shortcuts) calling `findWaveformEdge` on the active/highlighted signal and panning/snapping cursor A/B right to the edge; `+` / `-` / `Zoom A–B` / `Fit` buttons; show `Δt` and optional cycle count when a clock is present.
4. **One-Click RTL Lint UI:**
   - Add a `Lint RTL` button in `Sources` toolbar (and top flow/project area) calling `lintRtlProject({ project })`.
   - Show crisp pass/fail badge (`0 errors · 2 warnings · 0.4s`) and structured issue list (`code` pill like `LATCH`/`WIDTH`, `file:line`, message) where clicking any issue opens that file in `Sources` CodeMirror scrolled to that exact line!
5. **One-Click Post-ORFS LVS UI (`Dashboard.tsx`):**
   - Next to the `DRC / LVS / Antenna` signoff header in `PPA & Timing`, add a **`Run LVS`** button for ORFS projects once `6_final.gds` exists (calling `runPostLvs({ project })`).
   - Show live result: `LVS 0` green badge on pass, `LVS N` red badge + expandable mismatch list & `Open lvs.rpt` button on fail, or muted `LVS N/A` tooltip when `supported === false`.
6. **Preserve Existing Performance Invariants:**
   - Do NOT disturb `Layout.tsx`'s 0ms offscreen canvas reprojection pan/zoom, render pump, interactive LOD, or zero-extra-render Ruler!

---

## 6. Ownership Boundaries (`AGENTS.md`)
- **Claude (`feat/v034-verif-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v034.rs`.
- **GPT (`feat/v034-verif-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 7. Implementation Notes (Backend)

### Docker and SSH clients
- `crates/openhighway-runtime/src/locate.rs` looks in `PATH` first and then at the locations of §1. `C:\Program Files\...` is searched as well if `%ProgramFiles%` is not set.

### Simulation
- `RtlSimResult` is answered with `200` in all cases that concern the simulation: compile errors, missing netlists or models, timeouts and cancellation. `error` then says what to do. A second simulation of the same project is a `409`, and a request with an invalid or missing file is a `400` or `404` as before.
- After `cancel_rtl_sim`, the pending `run_rtl_sim` returns `succeeded: false` with `error: "the simulation was cancelled"`. The answer of `cancel_rtl_sim` comes when the simulation has ended, so another one can be started right away. `cancelled` is `false` if there was none. **The waveform of a cancelled simulation can be unreadable**, because the simulator is killed. After a timeout it is complete, because the simulator can close it.
- The live log has `run_id: "sim-<project_id>"` and `node_id: "sim"`. `seq` starts at 1 for every simulation. At most 50,000 lines are shown live. `logs/sim-<time>-<n>.log` has up to 64 MB. There are no `run_started` and `run_finished` events for it.
- Everything is one call of `sh` on the target (`crates/openhighway-executor/src/rtl_sim.sh`). For ORFS images, `hpretl/iic-osic-tools` is used as before.

### Build cache
- The key has the simulator, `sim_mode`, `build_profile`, the top modules, and the contents of the sources and headers. The script then compares the version of the simulator, the netlist, the cell models and all files that were really included. This way an entry is never used if a new netlist has been written, or if a file is included that is not in the list.
- An entry has `state` and `inputs` next to `obj/simv` or `simv`. An interrupted build leaves no `state`, so it is not used.
- The 8 entries that were used last are kept. `clean_project_work` deletes all of them.
- **Deviation from §2.2:** `obj/` is not kept across edits. Verilator writes its makefile again each time, and Make then compiles everything again anyway. `ccache` does save that work. It is in the image, and its files are in `sim-cache/.ccache`. Without `ccache` on the target, an edit costs a complete build.
- `fast_run` and `fast_debug` make no difference for Icarus.
- FST needs `zlib.h` for Verilator. Without it, the automatic waveform is a VCD.

### Functional gate-level simulation
- The newest netlist is taken. If only the synthesis was run again, `post_pnr` still uses the older `6_final.v`.
- `simulator: "auto"` tries Icarus first here, and Verilator only if Icarus cannot compile the files. Verilator does not support all of the primitives in cell models, and gives wrong results for those of IHP SG13G2.
- Design sources are left out if they only define the design and modules below it. Packages stay, and so do modules that the testbench itself uses.
- A netlist has no parameters. If the testbench overrides some, compilation fails and `error` says why.
- There are models for sky130hd, gf180 and IHP SG13G2. There are none for nangate45, asap7 and sky130hs in the images, so these return an `error`.

### Waveforms
- `find_waveform_edge` also works for analog waveforms, where every sample with another value than the one before is an edge. A signal that is not in the file is a `404`.
- The first recorded value counts as a transition. If there is none in that direction, `found` is `false` and `x` and `value` are `null`.
- FST files of Icarus have no parameters at all. Those of Verilator have them, and they are `SignalKind::Other` as well.

### Lint
- `passed` is `error_count == 0`. Warnings do not count.
- `code` is what the tool says, without a prefix. Current Verilator versions distinguish `WIDTHTRUNC`, `WIDTHEXPAND` and `UNUSEDSIGNAL`, so the UI should not compare with `WIDTH` and `UNUSED` alone. Errors without a code are `SYNTAX`, or else `ERROR`. `TOOL` means that the tool itself failed. Icarus has no codes. Some of its messages get the code of Verilator, and the other warnings are `WARNING`.
- Which issues there are depends on the version of the tool on the target. For example, Verilator 5.020 rejects mixed blocking and non-blocking assignments (`BLKANDNBLK`), and 5.054 does not.
- With `files`, the top module is only given if it is in one of them. Packages are put first.
- `raw_output` leaves out the middle of very long outputs.

### LVS
- `supported: false` is only for PDKs without a mapping. A missing layout is a `404`, a running flow or a second LVS of the project is a `409`, and a tool that fails is an error, not a result with `passed: false`.
- **sky130hs is mapped to `sky130A` but cannot be compared**: `hpretl/iic-osic-tools` does not have its cells. The error names the missing cell.
- The netlist of ORFS says nothing about the wells of gf180 cells. They are connected to the supply of the same cell before the comparison.
- `lvs_errors` goes to the run that was the latest one when the comparison started. It is not written if `gds_path` or `netlist_path` is given, since the result then says nothing about the run.
- `error_count` is at least 1 if `passed` is `false`. It counts the listed differences, and Netgen lists many nets for one wrong connection. `mismatches` is therefore no list of causes.
- The report is replaced each time. HTTP projects in one workspace with the same `top_module` share its name.

### CLI
- `openhighway sim --mode --profile --clean`, `openhighway lint` and `openhighway lvs` call the same code. `lint` and `lvs` have `--json`.

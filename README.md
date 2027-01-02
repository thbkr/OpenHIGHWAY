# OpenHIGHWAY

**The high-speed open-source ASIC & Analog/Mixed-Signal Workbench built over proven headless EDA engines.**

OpenHIGHWAY replaces slow, fragmented legacy EDA front-ends and hand-written Tcl/Makefile boilerplate with a unified, Vivado/ADE-inspired native workbench — while keeping **100% silicon-proven open-source engines** (OpenROAD/ORFS, Yosys, OpenSTA, KLayout, LibreLane, ngspice, Verilator) untouched underneath.

## Core Design Principles
- **Zero Engine Rewrites:** Orchestrates proven headless EDA tools rather than reinventing P&R/DRC engines.
- **Adaptive Hardware Acceleration:** Automatically selects `DiscreteGpu` -> `IntegratedGpu` (Unified Memory: Apple Silicon, Intel Arc/Iris, AMD Radeon) -> `CpuFallback` (`rayon` multi-threading).
- **Local + Docker + Lab Linux Server (SSH):** Run heavy compute on 128-core lab servers via a rootless single-binary `openhighway-agent` (supporting native installs, Apptainer/Singularity, and Slurm) while rendering layouts at high FPS on your laptop's GPU/iGPU.
- **Digital, Analog & Mixed-Signal Ready from Day 1:** Powered by a single DAG + Typed Artifact engine (`openhighway-core`) that handles linear RTL-to-GDSII flows, parallel analog PVT corner sweeps, and mixed-signal macro integration without framework rewrites.

## Verification Trust Matrix
OpenHIGHWAY does not replace a signoff tool. Results come from two kinds of checks, and only the first kind is signoff.

| Check | Engine | What a pass means |
| :--- | :--- | :--- |
| **External signoff engines** | | |
| Timing and power | OpenSTA | The constraints are met in the corners that were analyzed, as far as the SDC file is right |
| DRC | Magic, KLayout | The layout follows the rule deck of the PDK |
| LVS | Netgen | The layout has the devices and connections of the netlist |
| Formal equivalence (LEC) | Yosys, or Kepler in ORFS | The netlist does the same as the RTL |
| RTL simulation | Verilator, Icarus Verilog | The testbench passes. What it does not exercise is not checked |
| Analog corners | ngspice | The measurements meet the specifications in the simulated corners |
| **Built-in advisory pre-checks** | | |
| CDC & RDC audit | Structure of the RTL, or of the Yosys netlist if there is one | Every crossing that was found has a known synchronizer. Not a proof, and no replacement for a formal CDC tool |
| SDC audit | Static look at the constraint file | No missing or obviously dangerous constraint was found. Only OpenSTA tells whether the timing is met |
| 3D via pillars | Geometry of the layout | A heuristic for stacked vias and single cuts. It knows neither currents nor electromigration rules |
| Run Diff noise band | 95 % Student-t interval of three or more runs that only differ in their seeds | A difference within the band may be noise. With fewer than five runs, the band is wide and can hide real changes |

- The CDC and SDC audits can only stop a tapeout, never approve one. A CDC audit that has not seen the whole design (missing modules, macros that are not expanded, a design that is too large) is `incomplete` and fails, also in the tapeout checklist and the TRR report. So does an SDC audit with an error.
- The CDC audit accepts a bus with a synchronizer for each bit only if its logic is that of a Gray code, `x ^ (x >> 1)`. Names do not matter.
- Every answer of both audits has a `coverage_note` with the limits of the check.

## Server Security & Remote Access
`openhighway-server` binds to `127.0.0.1` by default (port 7420) and has **no built-in authentication**. Whoever can reach the port can read and change the files of the workspace and start tools with your rights. On a computer that several people use, this includes everybody who is logged in there.

Remote access **must** use SSH port forwarding. With the server running on `host`, open the tunnel on your own computer:
```bash
ssh -L 7420:127.0.0.1:7420 user@host
```
Then `http://127.0.0.1:7420` on your computer is the server. Never expose the port directly on a network that you do not trust, neither with a reverse proxy nor with a port mapping of a container. To run only the tools on another machine, use the [SSH target](#lab-servers-ssh) instead, which needs no server there.

## Repository Layout
- `crates/openhighway-core` — Invariant DAG graph, typed artifacts, config schemas, PPA/analog metrics, and IPC contracts (zero UI dependencies).
- `crates/openhighway-hw-probe` — Automatic dGPU / iGPU / CPU detection & memory-aware cache profiling.
- `crates/openhighway-runtime` — `ExecutionRuntime` trait (`LocalRuntime`, `DockerRuntime`, `SshRemoteRuntime`).
- `crates/openhighway-executor` — Async DAG executor: parallel waves, partial runs, cancellation, and `AppEvent` streaming (`RunManager`, `EventStream`). Also runs RTL simulations and parameter sweeps.
- `crates/openhighway-workspace` — Project files (`.ohw`), run history, sandboxed workspace files, starter templates, stage checkpoints and external viewers.
- `crates/openhighway-viz-core` — Streaming GDSII reader, DEF reader, R-tree per cell of the hierarchy, culling and LOD, and marker projection.
- `crates/openhighway-waveform` — Waveform engine: VCD, FST, ngspice `.raw` and CSV readers, and queries reduced to the width of the screen.
- `crates/openhighway-rtl` — Reads Verilog and SystemVerilog without a tool: finds the top module, sorts files, reads `.f` lists, checks projects before a run.
- `crates/openhighway-reports` — Critical paths, power and area per module from the reports of ORFS and LibreLane.
- `crates/openhighway-diagnostics` — Rules that explain failed runs and offer quick fixes.
- `crates/openhighway-renderer` — `RenderBackend` trait (`wgpu` GPU + `rayon` CPU fallback) emitting raw RGBA8 binary frames.
- `crates/openhighway-backend-common` — What the flow backends share: settings validation, DRC markers, and publishing layouts.
- `crates/openhighway-backend-orfs` — Official OpenROAD-flow-scripts adapter (`config.mk` + `constraint.sdc` generator, 6-stage DAG, metrics parser).
- `crates/openhighway-backend-librelane` — LibreLane adapter (`config.json` generator, Classic flow in 6 resumable stages, metrics, DRC and LVS report parsers).
- `crates/openhighway-backend-spice` — Analog `ngspice` adapter (deck per PVT corner, parallel sweep, testbench generator, Xschem export, measurement parser).
- `apps/cli` — Headless `openhighway` CLI (`hw`, `backends`, `schema`, `config`, `plan`, `run`, `report`, `scan`, `check`, `sweep`, `sim`, `waves`).
- `apps/server` — Axum HTTP/WebSocket + binary `/api/viz/frame` server (browser & remote server mode).
- `apps/remote-agent` — Rootless single-binary SSH agent for lab Linux servers.
- `apps/desktop/src-tauri` — Thin Tauri v2 desktop wrapper.
- `apps/desktop/ui` — React + TypeScript + Vite workbench UI (supports Tauri IPC, Axum HTTP, and standalone Mock mode).

## Quick Verification
```bash
# Verify Rust core, backends, CLI, server, and remote agent (headless-safe)
cargo test --workspace

# Equivalence proofs and CDC audits with the real Yosys (0.64 or later). Without the variable, they are skipped if it is missing
OPENHIGHWAY_REQUIRE_REAL_YOSYS=1 cargo test -p openhighway-executor --test signoff real_yosys_
OPENHIGHWAY_REQUIRE_REAL_YOSYS=1 cargo test -p openhighway-rtl --test real_yosys_cdc

# Inspect host hardware profile and ORFS schema
cargo run -p openhighway-cli -- hw
cargo run -p openhighway-cli -- schema orfs

# Start local Axum dev server (port 7420)
cargo run -p openhighway-server

# Start React UI dev server (port 5173, auto-proxies /api to 7420 or falls back to Mock mode)
cd apps/desktop/ui && npm install && npm run dev
```

## Projects
A project file (`.ohw`) is JSON: `{"format_version": 1, "project": ProjectManifest}`. Bare `ProjectManifest` files (`.json`) of earlier versions can still be opened, and stay in that format when saved. The endpoints and Tauri commands for projects, workspace files, templates, stage checkpoints and the Environment Doctor are listed in [docs/V02_CONTRACT.md](./docs/V02_CONTRACT.md).

- The last 200 runs of a project are kept in `.openhighway-work/<project id>/runs.json` and returned when it is opened.
- The server only opens and changes files inside its workspace. Neither `..` nor symbolic links lead out of it.
- The desktop app opens projects anywhere. The workspace becomes the directory that the sources of the project are relative to: the one last used with it, that of the project file, or one above.
- The Environment Doctor starts the tools of a backend on the selected target and tells what is missing and how to get it. It knows the location configured in the target, but not those in the settings of a project (`flow_home`, `librelane_home`, `pdk_root`). Without an open project, it works in a temporary directory.

## Desktop App
```bash
cd apps/desktop/ui && npm ci
cd ../src-tauri && npx @tauri-apps/cli@2 build     # or `dev`
```
On Ubuntu, this needs `libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libayatana-appindicator3-dev patchelf`. The installers end up in `target/release/bundle`, and are attached to GitHub releases: `.deb` and `.AppImage`, `.dmg` (Apple Silicon, macOS 13.3 or later) and `.msi`. They are not signed with a certificate, so macOS and Windows warn about them. Like the archives with the CLI and the server, they contain the compiler [slang](https://github.com/MikePopoloski/slang) for the exact Deep Scan. Own builds do not, and use one that is installed.

`.ohw` files are associated with the app by the `.deb`, `.dmg` and `.msi`. `openhighway-desktop my_chip.ohw` opens a project as well.

## Running Flows
Relative source paths refer to the workspace: `OPENHIGHWAY_WORKSPACE`, or the directory the server / desktop app was started in. A desktop app started from a menu uses `OpenHIGHWAY` in the documents of the user. Generated configuration and results go to `<workspace>/.openhighway-work/<project id>/`.

| | HTTP server | Tauri command |
| :--- | :--- | :--- |
| Start a run | `POST /api/flow/run` `{project, target_node_id?}` → `202 {run_id}` | `run_flow {project, targetNodeId}` → run id |
| Cancel a run | `POST /api/flow/cancel` `{run_id}` → `202 {run_id, cancelled}` | `cancel_run {runId}` → `{cancelled}` |
| Receive events | WebSocket `/api/events`, one JSON `AppEvent` per message | listen to `app-event`, then call `subscribe_events` |

- Subscribe before starting a run; its first events can arrive before the start request returns.
- A new subscriber first gets a `run_started` with current node statuses for each run in progress, so a reloaded page can restore its state. A client that falls far behind gets an `error` event and is brought up to date the same way.
- A run that has left files is described by a `run_started` with the same `run_id` once more, right before its `run_finished`. The `produced_artifacts` of its stages list them: layouts, netlists, parasitics, reports and waveforms. The plan of a flow has those that are left of earlier runs.
- Every run ends with exactly one `run_finished`, also after a failure or cancellation. Nodes outside a partial run stay `pending`.
- `metrics.extra.overlay_markers` holds DRC and critical path positions as a list of `OverlayMarker`.
- A project can have one active run at a time (`409` otherwise).
- The server only accepts browser requests from pages served on `localhost`.

All three backends (`orfs`, `librelane`, `spice`) run this way, on every target. The CLI runs a project file:
```bash
cargo run -p openhighway-cli -- run project.ohw               # Ctrl-C cancels; exit code 0 only if the run succeeded
cargo run -p openhighway-cli -- run project.ohw --to synth    # only this node and what it depends on
cargo run -p openhighway-cli -- run project.ohw --json        # one AppEvent per line
cargo run -p openhighway-cli -- check project.ohw             # finds mistakes without starting a tool
cargo run -p openhighway-cli -- report project.ohw            # critical paths, power and area per module as JSON
cargo run -p openhighway-cli -- scan rtl                      # sorts RTL files and finds the top module
```
If something went wrong, `run` also explains it with the rules of `openhighway-diagnostics`. `config` and `plan` print the generated tool configuration and the flow graph without running anything.

### SystemVerilog and Chip Size
Projects with `.sv` or `.svh` files are read by [slang](https://github.com/povik/yosys-slang) for synthesis, because Yosys itself does not support e.g. `import` in a module header. `hdl_frontend` (ORFS) and `USE_SLANG` (LibreLane) switch it on or off.

- List headers (`.svh`, `.vh`) among the sources as well: their directories become include directories. With slang, all files are then read as one compilation unit, so their order matters for macros.
- `die_area` / `DIE_AREA`, e.g. `0 0 800 800`, sets the size in µm instead of the utilization. Without `core_area`, ORFS gets a margin of 5 % of the shorter side, but at most 10 µm, and 17.5 µm for `ihp-sg13g2` because of its power ring. LibreLane has a margin of its own.

### LibreLane
Runs the Classic flow of LibreLane 2 or 3, found on `PATH`, as a Python module, or at *LibreLane Location*. PDKs: `sky130A`, `gf180mcuD`, `ihp-sg13g2`. An installed PDK is used as it is; without one, LibreLane downloads it.

- The flow has six stages: `synth`, `floorplan`, `place`, `cts`, `route` and `signoff`. Together they execute exactly the steps of an undivided run. Each updates the metrics and leaves a `.def` for `list_checkpoints`, except for `synth`.
- A stage is not repeated if nothing it depends on has changed: the sources and files they include, the settings that matter up to there, the PDK and the target. `FP_CORE_UTIL`, `DIE_AREA` and `CORE_AREA` matter from `floorplan` on, `PL_TARGET_DENSITY_PCT` from `place` on, all others from `synth` on. Delete `.openhighway-work/<project id>/runs` to repeat everything, e.g. after an update of LibreLane.
- A finished layout with timing, DRC or LVS violations is a run with warnings. Without a finished layout, the run fails.
- `drc_violations` is the highest count of the routing, Magic and KLayout checks, because these overlap. `metrics.extra.signoff` has each of them, and the LVS result.
- Violations found by KLayout inside of standard cells or macros are counted, but have no marker.
- LibreLane 2 has no slang and refuses the setting for it. Set `USE_SLANG` to `false` there if a project has `.sv` files.

### Analog Corner Sweeps (ngspice)
Each corner such as `tt_25c`, `ff_m40c` or `ss_125c_1v62` is a process, a temperature, and optionally a supply. Without a supply, `ss` corners run 10 % below and `ff` corners 10 % above the nominal one (*Supply Tolerance*). That is 1.8 V for sky130A, 1.2 V for ihp-sg13g2 and 3.3 V for gf180mcuD, unless the project sets *Nominal Supply (VDD)*, for instance to 3.3 V for the thick-oxide devices of ihp-sg13g2. Up to *Parallel Corners* are simulated at the same time.

The sources are SPICE netlists or Xschem schematics (`.sch`, exported with `xschem` where the flow runs), in one of these forms:
- **A testbench** with a `.control` section, or with analyses (`.ac`, `.tran`, ...) and `.meas` cards. Use `{VDD}` for the supply of the corner.
- **A bare amplifier**, a subcircuit named like the top cell with ports such as `inp inn out vdd vss`. It gets an open-loop testbench measuring gain, unity-gain bandwidth, phase margin and power.

The models of the PDK are loaded for the process of each corner, so netlists must not load them themselves. Turn off *Load PDK Models* for netlists that bring their own.

- Measurements named `dc_gain_db`, `ugbw_hz`, `phase_margin_deg` and `power_mw` (or `power`, in W) fill the fields of `AnalogCornerMetrics`; all others go to `custom_specs`.
- *Specifications* such as `dc_gain_db >= 60, slew >= 2e6` decide whether a corner passes. A failed or missing measurement does not pass.
- `metrics.extra.corner_summary` and `summary.json` in the run directory have the worst cases over all corners.

### Lab Servers (SSH)
The `ssh_remote` target runs flows on a Linux server without root access or a daemon there. It uses the system's `ssh`, so aliases, keys and jump hosts from `~/.ssh/config` work. There is no prompt for passwords or new host keys: `ssh <host>` has to work without questions first.

On first use, `openhighway-agent` is copied to `~/.cache/openhighway` on the server. The desktop installers and the archives with the CLI and the server already contain it for Linux on x86_64, as the static binary `openhighway-agent-Linux-x86_64`, which runs on any distribution. There is nothing to build or to install for such servers.

Only servers with another processor, and own builds of OpenHIGHWAY, need an agent that you build yourself. Put it next to the server / desktop executable as `openhighway-agent-Linux-aarch64` (or `-x86_64`), or point `OPENHIGHWAY_AGENT_BIN` to it. For ARM:
```bash
rustup target add aarch64-unknown-linux-musl
cargo build --release -p openhighway-agent --target aarch64-unknown-linux-musl
```

- Changed source files are uploaded before a run; the final layout is downloaded after it. Files that sources refer to, such as Verilog includes, are not found automatically and must already be on the server.
- `apptainer_image` runs the tools with `apptainer exec`: a path (relative to the remote directory) or a URI such as `docker://openroad/orfs`.
- `slurm_partition` submits every command with `srun` as a single task. Set CPUs, memory and time limit with Slurm's variables in the profile on the server, e.g. `export SRUN_CPUS_PER_TASK=16`. The remote directory must be shared with the compute nodes.
- Cancelling a run or losing the connection stops everything that was started on the server.

To test against a real server:
```bash
OPENHIGHWAY_TEST_SSH_HOST=myserver OPENHIGHWAY_AGENT_BIN=<binary> cargo test -p openhighway-agent -- --ignored
```

### Docker
The Docker target never pulls images by itself; run `docker pull openroad/orfs` first, or `docker pull hpretl/iic-osic-tools` for LibreLane, ngspice, Xschem and their PDKs. A blank image name selects an installed image that has the tools of the backend. For ORFS, `hpretl/iic-osic-tools` ships the tools but not the makefile: mount an ORFS checkout and set *ORFS Location* to its path inside the container.

The Docker runtime also has a test against a real daemon:
```bash
docker pull busybox && cargo test -p openhighway-runtime -- --ignored
```
So does the SPICE backend, against an installed ngspice: `cargo test -p openhighway-backend-spice -- --ignored`.

## Parameter Sweeps
`POST /api/sweep/run` / `run_sweep` runs a flow for every combination of config values, up to 64, and marks the best results (Pareto frontier).
```bash
cargo run -p openhighway-cli -- sweep project.ohw --axis clock_period_ns=4,5,6 --axis core_utilization=30,40 --parallel 2 --to route
```
- Every point has a run directory of its own, `.openhighway-work/<project id>-<sweep id>-<index>`, with its log in `run.log`. These directories are not deleted automatically.
- Points are not part of the run history. The last 50 sweeps are kept in `sweeps.json` of the project.

## Simulating RTL and Viewing Waveforms
`POST /api/sim/rtl` / `run_rtl_sim` compiles a testbench together with the sources of the project, runs it on the target of the project, and returns the waveform it wrote.
```bash
cargo run -p openhighway-cli -- sim project.ohw tb/tb_top.v
cargo run -p openhighway-cli -- waves .openhighway-work/<project id>/sim/waves.vcd
```
- Uses Icarus Verilog, or Verilator 5 if that is not installed or was chosen. For SystemVerilog, i.e. `.sv` and `.svh` files, or a testbench with `package`, `import` or `assert property`, Verilator comes first. `openroad/orfs` has neither, so `hpretl/iic-osic-tools` is used in its place if it is installed.
- The simulation runs in the workspace root, like the flows. A testbench without `$dumpvars` gets all of its signals recorded.
- `--plusarg +N_CYCLES=1000` is passed on to the testbench, and may be repeated. Missing directories of `$dumpfile("results/run/tb.vcd")` are created.
- A failed assertion ends a simulation with Verilator as a failure.
- It is stopped after 10 minutes (`OPENHIGHWAY_SIM_TIMEOUT` in seconds), or when it has written 2 GiB.
- `document_id` of a waveform is the path of a `.vcd`, `.fst`, `.raw` or `.csv` file relative to the workspace, or `demo_waveform`. A changed file is reloaded automatically.

The endpoints are described in [docs/V03_CONTRACT.md](./docs/V03_CONTRACT.md).

## Viewing Layouts
| | HTTP server | Tauri command |
| :--- | :--- | :--- |
| Bounds, layers and colors | `GET /api/viz/document?id=<document_id>` | `describe_layout {documentId}` |
| RGBA frame of a region | `POST /api/viz/frame` `ViewportRequest` | `render_layout_frame {req}` |

- `document_id` is the path of a `.gds` or `.def` file relative to the workspace, or `demo_soc` for the built-in demo. After a finished run it is in `metrics.extra.layout_document`.
- A `.def` shows the die and core area, cells and macros as boxes, pins, and wires. The layer numbers of what has none in GDSII begin at 10000. Sizes of cells and widths of wires are read from `<layout>.def.cells`, a minimal LEF that the ORFS and LibreLane backends write for the result of each stage. Without it, a DEF from elsewhere shows cells as estimates.
- Markers are read from `<layout>.gds.markers.json`, which the ORFS and LibreLane backends write. A changed file is reloaded automatically.
- An empty `visible_layers` shows all layers.
- Edges that are not horizontal or vertical are drawn as fine stairs, and round path ends as squares.

The desktop app renders on the GPU (Vulkan, Metal, DX12) and falls back to the CPU. The server does so with `cargo run --release -p openhighway-server --features gpu`. The GPU tests also run on software Vulkan (`mesa-vulkan-drivers`):
```bash
cargo test -p openhighway-renderer --features gpu
```

## Multi-Agent Development Guides
- Architecture & invariants: [ARCHITECTURE.md](./ARCHITECTURE.md)
- Ownership & contract rules: [AGENTS.md](./AGENTS.md)
- Rust Backend / Execution / Rendering guide (Claude): [CLAUDE.md](./CLAUDE.md)
- Frontend / UI Workbench guide (GPT): [docs/UI_CONTRACT.md](./docs/UI_CONTRACT.md)

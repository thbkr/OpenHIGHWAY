# OpenHIGHWAY

**The high-speed open-source ASIC & Analog/Mixed-Signal Workbench built over proven headless EDA engines.**

OpenHIGHWAY replaces slow, fragmented legacy EDA front-ends and hand-written Tcl/Makefile boilerplate with a unified, Vivado/ADE-inspired native workbench — while keeping **100% silicon-proven open-source engines** (OpenROAD/ORFS, Yosys, OpenSTA, KLayout, LibreLane, ngspice, Verilator) untouched underneath.

## Core Design Principles
- **Zero Engine Rewrites:** Orchestrates proven headless EDA tools rather than reinventing P&R/DRC engines.
- **Adaptive Hardware Acceleration:** Automatically selects `DiscreteGpu` -> `IntegratedGpu` (Unified Memory: Apple Silicon, Intel Arc/Iris, AMD Radeon) -> `CpuFallback` (`rayon` multi-threading).
- **Local + Docker + Lab Linux Server (SSH):** Run heavy compute on 128-core lab servers via a rootless single-binary `openhighway-agent` (supporting native installs, Apptainer/Singularity, and Slurm) while rendering layouts at high FPS on your laptop's GPU/iGPU.
- **Digital, Analog & Mixed-Signal Ready from Day 1:** Powered by a single DAG + Typed Artifact engine (`openhighway-core`) that handles linear RTL-to-GDSII flows, parallel analog PVT corner sweeps, and mixed-signal macro integration without framework rewrites.

## Repository Layout
- `crates/openhighway-core` — Invariant DAG graph, typed artifacts, config schemas, PPA/analog metrics, and IPC contracts (zero UI dependencies).
- `crates/openhighway-hw-probe` — Automatic dGPU / iGPU / CPU detection & memory-aware cache profiling.
- `crates/openhighway-runtime` — `ExecutionRuntime` trait (`LocalRuntime`, `DockerRuntime`, `SshRemoteRuntime`).
- `crates/openhighway-executor` — Async DAG executor: parallel waves, partial runs, cancellation, and `AppEvent` streaming (`RunManager`, `EventStream`).
- `crates/openhighway-viz-core` — Renderer-independent layout spatial index, frustum culling, and sub-pixel LOD IR.
- `crates/openhighway-renderer` — `RenderBackend` trait (`wgpu` GPU + `rayon` CPU fallback) emitting raw RGBA8 binary frames.
- `crates/openhighway-backend-orfs` — Official OpenROAD-flow-scripts adapter (`config.mk` + `constraint.sdc` generator, 6-stage DAG, metrics parser).
- `crates/openhighway-backend-librelane` — LibreLane adapter skeleton.
- `crates/openhighway-backend-spice` — Analog `ngspice` PVT corner-sweep DAG adapter skeleton.
- `apps/cli` — Headless `openhighway` CLI (`hw`, `backends`, `schema`).
- `apps/server` — Axum HTTP/WebSocket + binary `/api/viz/frame` server (browser & remote server mode).
- `apps/remote-agent` — Rootless single-binary SSH agent for lab Linux servers.
- `apps/desktop/src-tauri` — Thin Tauri v2 desktop wrapper.
- `apps/desktop/ui` — React + TypeScript + Vite workbench UI (supports Tauri IPC, Axum HTTP, and standalone Mock mode).

## Quick Verification
```bash
# Verify Rust core, backends, CLI, server, and remote agent (headless-safe)
cargo test --workspace

# Inspect host hardware profile and ORFS schema
cargo run -p openhighway-cli -- hw
cargo run -p openhighway-cli -- schema orfs

# Start local Axum dev server (port 7420)
cargo run -p openhighway-server

# Start React UI dev server (port 5173, auto-proxies /api to 7420 or falls back to Mock mode)
cd apps/desktop/ui && npm install && npm run dev
```

## Running Flows
Relative source paths refer to the workspace: `OPENHIGHWAY_WORKSPACE`, or the directory the server / desktop app was started in. Generated configuration and results go to `<workspace>/.openhighway-work/<project id>/`.

| | HTTP server | Tauri command |
| :--- | :--- | :--- |
| Start a run | `POST /api/flow/run` `{project, target_node_id?}` → `202 {run_id}` | `run_flow {project, targetNodeId}` → run id |
| Cancel a run | `POST /api/flow/cancel` `{run_id}` → `202 {run_id}` | `cancel_run {runId}` |
| Receive events | WebSocket `/api/events`, one JSON `AppEvent` per message | listen to `app-event`, then call `subscribe_events` |

- Subscribe before starting a run; its first events can arrive before the start request returns.
- A new subscriber first gets a `run_started` with current node statuses for each run in progress, so a reloaded page can restore its state. A client that falls far behind gets an `error` event and is brought up to date the same way.
- Every run ends with exactly one `run_finished`, also after a failure or cancellation. Nodes outside a partial run stay `pending`.
- `metrics.extra.overlay_markers` holds DRC and critical path positions as a list of `OverlayMarker`.
- A project can have one active run at a time (`409` otherwise).
- The server only accepts browser requests from pages served on `localhost`.

The Docker target never pulls images by itself; run `docker pull openroad/orfs` first. A blank image name selects an installed `openroad/orfs` or `hpretl/iic-osic-tools` image. The latter ships the tools but not the ORFS makefile: mount an ORFS checkout and set *ORFS Location* to its path inside the container.

The Docker runtime also has a test against a real daemon:
```bash
docker pull busybox && cargo test -p openhighway-runtime -- --ignored
```

## Multi-Agent Development Guides
- Architecture & invariants: [ARCHITECTURE.md](./ARCHITECTURE.md)
- Ownership & contract rules: [AGENTS.md](./AGENTS.md)
- Rust Backend / Execution / Rendering guide (Claude): [CLAUDE.md](./CLAUDE.md)
- Frontend / UI Workbench guide (GPT): [docs/UI_CONTRACT.md](./docs/UI_CONTRACT.md)

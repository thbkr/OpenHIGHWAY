# CLAUDE.md — Backend, Execution & Renderer Implementation Guide

You own the Rust core, execution runtimes, EDA backend adapters, hardware probing, and layout/waveform visualization engine (`crates/**`, `apps/cli`, `apps/server`, `apps/remote-agent`, and `apps/desktop/src-tauri`).

Do **not** modify React components in `apps/desktop/ui/src/` except when updating `apps/desktop/ui/src/contracts/protocol.ts` in lockstep with `crates/openhighway-core`.

## Invariants to Preserve
1. Never put UI logic inside `crates/*`.
2. Backends (`backend-orfs`, `backend-librelane`, `backend-spice`) must execute all commands and file I/O through `ExecutionRuntime` — never call `std::process::Command` directly inside a backend adapter.
3. Never return raw GDSII polygon lists over JSON IPC. Render into `RenderedFrame` (RGBA8 bytes) via `openhighway-renderer`.
4. Always preserve `CpuTileBackend` (`rayon`) fallback whenever GPU initialization fails or is unavailable.

## Priority Implementation Backlog

### Phase 1 — Real DAG Executor & ORFS Execution (Local + Docker)
1. **DAG Runner (`crates/openhighway-core` or new `crates/openhighway-executor`):**
   - Execute `FlowGraph::execution_waves()` with `tokio::task::JoinSet` for parallel nodes within each wave.
   - Emit `AppEvent::{RunStarted, NodeStatusChanged, LogBatch, RunMetricsUpdated, RunFinished}` over a broadcast channel.
   - Support `target_node_id` (`subgraph_to`) and clean cancellation (`CancellationToken`).
2. **Docker Runtime (`crates/openhighway-runtime`):**
   - Implement `DockerRuntime` using `bollard` or async `docker run --rm` with bind mounts and live stdout/stderr streaming.
   - Auto-detect `openroad/orfs` and `hpretl/iic-osic-tools` images in `health_check()`.
3. **ORFS Execution & Report Parsing (`crates/openhighway-backend-orfs`):**
   - Write generated `config.mk` and `constraint.sdc` via `ExecutionRuntime`.
   - Execute `make DESIGN_CONFIG=... <target>` per node (`synth`, `floorplan`, `place`, `cts`, `route`, `finish`).
   - Parse `metadata-base-ok.json`, STA timing reports (extracting `OverlayMarker`s for critical paths), and DRC reports into `RunMetrics` and `OverlayMarker`.
4. **Live WebSocket & Run Endpoints (`apps/server` & `apps/desktop/src-tauri`):**
   - Wire `POST /api/flow/run`, `POST /api/flow/cancel`, and `GET /api/events` (WebSocket) streaming `AppEvent`.

### Phase 2 — Lab Linux Server SSH Remote Agent & High-Speed GDSII/GPU Engine
5. **Rootless SSH Agent (`apps/remote-agent` + `SshRemoteRuntime`):**
   - Extend `openhighway-agent` with streaming `exec`, `write_file`, `read_file`, `fetch_file`, plus optional `apptainer exec` and `srun` wrappers.
   - Implement `SshRemoteRuntime` using OpenSSH ControlMaster multiplexing over stdio JSON-RPC.
6. **Real GDSII Parser + Spatial Index (`crates/openhighway-viz-core`):**
   - Implement streaming binary GDSII parser (struct/AREF/SREF hierarchy flattening or lazy hierarchy traversal + R-Tree spatial index).
   - Add DRC & Timing Path `OverlayMarker` projection into `ViewportScene`.
7. **GPU Instanced Renderer (`crates/openhighway-renderer`, `--features gpu`):**
   - Implement `WgpuBackend` offscreen texture + instanced rectangle WGSL pipeline with persistent GPU buffers per `document_id`.
   - Support both Discrete GPU and Unified-Memory Integrated GPU (`Apple Silicon`, `Intel Arc/Iris`, `AMD iGPU`), automatically falling back to `CpuTileBackend`.

### Phase 3 — LibreLane & Analog SPICE Cockpit
8. **LibreLane Adapter (`crates/openhighway-backend-librelane`):**
   - Execute `librelane config.json` and parse `final/metrics.json`.
9. **Analog SPICE Adapter (`crates/openhighway-backend-spice`):**
   - Generate per-corner `ngspice` decks, execute parallel corner wave via DAG executor, parse `.raw` waveforms and `.meas` specs into `AnalogCornerMetrics`.

## Verification Commands
```bash
cargo check --workspace
cargo test --workspace
cargo run -p openhighway-cli -- hw
```

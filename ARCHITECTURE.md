# OpenHIGHWAY Architecture Blueprint

This document defines the **four invariant architectural boundaries** designed so OpenHIGHWAY scales from Digital ORFS to LibreLane, Analog SPICE PVT sweeps, Mixed-Signal SoCs, Lab Linux Servers, and Gigabyte-scale GDSII rendering **without rewriting the framework**.

---

## The 4 Invariant Boundaries

### 1. General DAG + Typed Artifact Flow Model (`openhighway-core`)
- Flows are **never** hardcoded as a linear digital enum.
- Every flow is a `FlowGraph` of `FlowNode` entries connected via `depends_on` and typed `ArtifactKind`s.
- `FlowGraph::execution_waves()` topologically partitions nodes into parallelizable waves:
  - **ORFS (Digital):** 6 sequential waves (`synth -> floorplan -> place -> cts -> route -> finish`).
  - **SPICE (Analog PVT Sweep):** 3 waves (`netlist -> [tt_25c, ss_125c, ff_m40c in parallel] -> summarize`).
  - **Mixed-Signal:** Analog macro generation wave + Digital top integration wave inside one graph.

### 2. Execution Location Transparency (`openhighway-runtime`)
- Backend adapters **never** call `std::process::Command` or `std::fs` directly for EDA jobs.
- Every tool execution and file operation flows through `ExecutionRuntime`:
  - `LocalRuntime` — native host tools.
  - `DockerRuntime` — official ORFS (`openroad/orfs`) or `hpretl/iic-osic-tools` containers.
  - `SshRemoteRuntime` — deploys/connects to the rootless `openhighway-agent` binary on lab Linux servers (supporting existing lab modules, Apptainer/Singularity, and Slurm).
- Heavy compute runs on the server; only logs, compact metrics, and cached layout/waveform artifacts stream to the client.

### 3. Renderer-Independent Visualization IR + Binary Frame Streaming (`viz-core` + `renderer`)
- **Rule:** Large GDSII polygons or SPICE waveforms MUST NEVER be serialized as JSON to the React UI.
- `openhighway-viz-core` owns parsing, R-Tree spatial indexing, frustum culling, and sub-pixel LOD filtering, producing a compact `ViewportScene`.
- `openhighway-renderer` implements `RenderBackend`:
  - `WgpuBackend` (dGPU Vulkan/DX12/Metal + Unified-Memory iGPU).
  - `CpuTileBackend` (`rayon` multi-threaded fallback).
- Only the viewport-sized RGBA8 framebuffer (`width * height * 4` bytes) crosses the UI boundary (`tauri::ipc::Response` or `POST /api/viz/frame` `application/octet-stream`). Thus UI memory and latency stay constant regardless of whether the GDSII file is 50 MB or 5 GB.

### 4. Strict Core ↔ UI Separation (Hexagonal Architecture)
- `crates/openhighway-core` has **zero UI dependencies**.
- Headless Linux lab servers can run `cargo check --workspace` and `cargo test --workspace` without GTK/WebKitGTK because `apps/desktop/src-tauri` is isolated outside the headless workspace members.
- The React UI talks exclusively through `OpenHighwayClient` (`TauriTransport` | `HttpTransport` | `MockTransport`), allowing:
  - Native desktop packaging (Tauri v2),
  - Browser / remote-server hosting (Axum `openhighway-server`), and
  - Standalone parallel UI development (`MockTransport`).

---

## Declarative Extension Points (Low Contributor Barrier)
- PDK metadata (layer tables, default colors, supported backends) lives in `schemas/pdk/*.yaml` so semiconductor engineers can contribute new PDKs without writing Rust.
- Backend configuration forms are driven by `ConfigSchema`, keeping GUI forms synchronized with backend options automatically.

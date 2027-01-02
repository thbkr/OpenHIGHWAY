# Multi-Agent Ownership & Coordination Rules

OpenHIGHWAY is structured for clean parallel development between a **Rust Backend / Execution Agent (Claude)** and a **Frontend / UI Agent (GPT)**.

## Ownership Matrix

| Path | Owner | Responsibility |
| :--- | :--- | :--- |
| `crates/**` | **Claude (Backend/Core)** | DAG executor, runtimes (Local/Docker/SSH), hardware probing, GDSII/SPICE parsers, `wgpu`/CPU renderer, ORFS/LibreLane/SPICE adapters |
| `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**` | **Claude (Backend/Core)** | Headless CLI, Axum HTTP/WS server, rootless SSH remote agent |
| `apps/desktop/src-tauri/**` | **Claude (Backend/Core)** | Thin Tauri v2 IPC command & event bindings |
| `apps/desktop/ui/**` | **GPT (UI/Frontend)** | Vivado/ADE-inspired React/TS UI, Flow Navigator, Schema Form, PPA & Corner Dashboard, Virtualized Logs, Binary Canvas Layout Viewport |
| `schemas/pdk/*.yaml` | **Shared** | Declarative PDK layer/metadata descriptors |

## Frozen Shared Contracts (Lockstep Rule)
The boundary between Rust and TypeScript is defined by TWO mirrored files:
1. Rust source of truth: `crates/openhighway-core/src/{flow,schema,project,metrics,protocol}.rs`
2. TypeScript mirror: `apps/desktop/ui/src/contracts/protocol.ts`

**Rules:**
- Never rename JSON fields or `#[serde(tag = ...)]` enum tags on only one side.
- Never transfer raw GDSII polygon arrays over JSON IPC; always use `ViewportRequest` -> binary RGBA8 buffer.
- Keep `apps/desktop/src-tauri` out of root `Cargo.toml` `members` so headless CI and lab Linux servers build without GTK/WebKitGTK.

## Verification Gates
- Backend changes must pass: `cargo test --workspace`
- UI changes must pass: `cd apps/desktop/ui && npm run build`

## Language Policy
- Write all repository and GitHub-facing content strictly in **English** so international contributors and users can read it: commit messages, PR titles and descriptions, issue comments, release notes, documentation (`README.md`, `docs/**`), and code comments.


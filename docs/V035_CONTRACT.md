# OpenHIGHWAY v0.3.5 Shared Contract (`Claude <-> GPT`)

This specification locks the exact backend fixes, multi-window commands, and UI layout capabilities for **v0.3.5 (Windows Docker Permission Unification, Live LVS Streaming & Cancel, Vivado-Style Resizable Split Panes, Split View, & Native Pop-Out Multi-Windows)** so **Claude (Backend/Core/Tauri)** and **GPT (UI)** can develop in parallel with zero mismatches.

Shared Rust types live in `crates/openhighway-core/src/v035.rs`, mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Windows Docker Permission Unification & `/tmp` Magic Extraction

### Root Cause Fixed
On Windows Docker Desktop, `openroad/orfs` runs as `root` (uid `0`, creating directories under `.openhighway-work/<project_id>/` with mode `0755`), while `hpretl/iic-osic-tools` runs its entrypoint as `designer` (uid `1000`), causing `Permission denied` when `lvs.sh`, `rtl_sim.sh`, or LibreLane try to create subdirectories inside `.openhighway-work/<project_id>/`.

### Requirements (`crates/openhighway-runtime` & `crates/openhighway-executor`)
1. **Unify Windows Container UID (`crates/openhighway-runtime/src/docker.rs`):**
   - On `#[cfg(unix)]`, keep `--user <host_uid>:<host_gid>` unchanged so Linux/macOS host files are never owned by root.
   - On `#[cfg(not(unix))]` (Windows): for `DockerImageFamily::IicOsicTools` (and whenever `--user` is omitted), pass `--user 0:0` (or `-e USER_ID=0 -e GROUP_ID=0` and `--user 0:0` — verify `hpretl/iic-osic-tools --skip` honors it without breaking `PATH`/tools/PDK env!) so `openroad/orfs` and `hpretl/iic-osic-tools` share identical write permissions on mounted Windows workspaces.
2. **Isolate Magic Extraction Scratch to `/tmp` (`crates/openhighway-executor/src/lvs.sh`):**
   - Run Magic `extract all` / `ext2spice` scratch files inside a private container-local temp directory (`mktemp -d "${TMPDIR:-/tmp}/openhighway-lvs.XXXXXX"`, cleaned on `trap ... EXIT`) instead of `.openhighway-work/<project_id>/lvs/extract/`.
   - Benefits: eliminates bind-mount permission conflicts AND dramatically accelerates Magic extraction on Windows Docker Desktop by avoiding hundreds of `.ext` writes across NTFS/9p!
   - Write only the final report (`$LVS_REPORT`) back to the workspace (creating its parent dir safely).
3. **Also verify `rtl_sim.sh` and `lint.rs`** never fail when `.openhighway-work/<project_id>/` was previously created by `openroad/orfs` on Windows.

---

## 2. Live LVS Progress Streaming & Cancellation

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Cancel running Post-ORFS LVS | `POST /api/signoff/lvs/cancel/{project_id}` | `cancel_post_lvs { projectId }` | `CancelLvsResponse` |

### Semantics
- Track the active LVS `CancellationToken` per `project_id` in `RunManager` (same pattern as `cancel_rtl_sim`).
- While `run_post_lvs` executes, stream live progress lines via `AppEvent::LogBatch` using:
  - `run_id: format!("lvs-{project_id}")`
  - `node_id: Some("lvs".into())`
  - Emit clear human-readable stage milestones (e.g. `"Exporting power-pin netlist from 6_final.odb..."`, `"Extracting layout with Magic (sky130A)..."`, `"Comparing layout vs schematic with Netgen..."`) plus filtered tool progress lines so large-chip LVS (20k+ instances) is transparent.
- When cancelled via `cancel_post_lvs`: stop the running container/process group immediately, clean up, and return `CancelLvsResponse { cancelled: true }` (or `cancelled: false` if none active); the pending `run_post_lvs` returns a clean cancellation error/result.

---

## 3. Native Detached Multi-Windows & Window Title (`apps/desktop/src-tauri`)

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Open or focus detached native window | *(browser uses `window.open`)* | `open_detached_window { req }` | `DetachedWindowInfo` |
| List open detached windows | *(N/A)* | `list_detached_windows` | `DetachedWindowInfo[]` |
| Close a detached window | *(N/A)* | `close_detached_window { label }` | `boolean` |
| Update current window title | *(browser uses `document.title`)* | `set_window_title { title }` | `null` |

### Semantics (`apps/desktop/src-tauri`)
- **`open_detached_window { req: OpenDetachedWindowRequest }`:**
  - Deterministic window label per panel: `format!("panel-{}", panel_slug)` (e.g. `"panel-layout"`, `"panel-waveforms"`, `"panel-logs"`, `"panel-sources"`, `"panel-config"`, `"panel-dashboard"`, `"panel-sweep"`).
  - If a window with that label already exists: update its title, unminimize & focus it, and return its `DetachedWindowInfo` (no duplicate orphan windows!).
  - Otherwise create a new Tauri v2 `WebviewWindow` (`WebviewUrl::App(...)`) pointing to:
    `index.html?detached=<panel>[&projectId=<id>][&projectPath=<path>][&doc=<document_id>]`
    with sensible defaults (`width: req.width.unwrap_or(1180.0)`, `height: req.height.unwrap_or(780.0)`, `min_inner_size(640.0, 420.0)`), sharing the exact same Rust `AppState` and receiving the exact same `openhighway://event` broadcasts (`app.emit(...)` broadcasts to ALL open windows!).
  - Ensure Tauri v2 window capabilities/permissions allow all open windows (`"windows": ["main", "panel-*"]` or wildcard `"*"`) to invoke existing IPC commands and listen to events!
- **`set_window_title { title }`:** Updates the calling `tauri::WebviewWindow`'s OS title bar safely.
- **Main window close behavior:** Closing the `"main"` window cleanly closes any remaining `"panel-*"` detached windows so no stray background windows keep the app alive after exiting!

---

## 4. Vivado-Style Resizable Panes, Split View, Pop-Out Windows & Flow Status Hydration (`GPT`)

1. **Transport Client Updates (`HTTP` / `Tauri IPC` / `Mock`):**
   - `cancelPostLvs(projectId)` → `POST /api/signoff/lvs/cancel/${enc(projectId)}` / `cancel_post_lvs { projectId }`
   - `openDetachedWindow(req)` → Tauri `open_detached_window { req }`; in HTTP/Mock mode opens a browser popup (`window.open("?detached=...", "openhighway-panel-" + req.panel, "popup,width=...,height=...")`) returning `DetachedWindowInfo`.
   - `setWindowTitle(title)` → Tauri `set_window_title { title }`; in HTTP/Mock sets `document.title = title`.
2. **Drag-to-Resize Splitters Everywhere (Zero Clipping!):**
   - Add crisp, responsive drag split handles (with `col-resize` / `row-resize` cursor and visual hover highlight) persisted to `localStorage` + a **`Reset Layout`** action in the `File` / view menu:
     - **Left `Flow Navigator` width** (collapsible + resizable `180px–420px`, with guaranteed vertical scroll so `Signoff STA & GDSII` is NEVER clipped above `Flow progress`!).
     - **Bottom Dock height** (`Run Logs / Warnings / Errors / Artifacts / Diagnostics`: resizable `110px–70vh` + **Maximize/Restore `⤢`** button!).
     - **Inner tab splitters:**
       - `Sources`: file sidebar ↔ CodeMirror editor
       - `Flow Config`: schema form ↔ generated config preview
       - `Layout`: chip canvas ↔ `Layers` sidebar (without recreating or disrupting `DocumentView`'s 0ms pan/zoom!)
       - `Waveforms`: left sidebar width, top module tree ↕ bottom signal list height, and waveform gutter width
3. **Main-Window Split View (2 Tabs Side-by-Side):**
   - Add a **Split View toggle** (`Split Right`) on the tab bar allowing engineers on a single monitor to view any two tabs side-by-side (e.g. `Sources` on left + `Waveforms` or `Layout` on right) with a draggable vertical divider between them!
4. **Vivado-Style Pop-Out / Float Windows (`⧉`):**
   - Every workspace tab (`Sources`, `Flow Config`, `PPA & Timing`, `Layout`, `Waveforms`, `Sweep`) and the bottom `Logs` dock gets a **`Pop out` (`⧉`)** button calling `openDetachedWindow(...)`.
   - When the app boots with `?detached=<panel>` in `window.location.search`:
     - Render a clean, distraction-free **detached panel shell** (compact top bar showing panel name, project badge, live connection indicator, and `Dock back` / close button — NO duplicate full header or Flow Navigator!).
     - Sync project context, active run state, logs, and selected checkpoints in real time via Tauri events / WebSocket + `BroadcastChannel("openhighway-sync")` (and re-fetch the open project from `projectPath` or backend on mount).
5. **Flow Navigator Stage Hydration on Reopen:**
   - When reopening a saved `.ohw` project (or selecting a past `RunRecord`), hydrate `Flow Navigator` stage statuses from existing `StageCheckpoint`s and the selected `RunRecord` (`succeeded` / completed stages show green checkmarks instead of resetting to `0 / 6` pending!).
6. **Live LVS Progress & Cancel + Dynamic Window Title:**
   - While `Run LVS` is executing, show a live progress indicator + **`Cancel LVS`** button calling `cancelPostLvs(project.id)`, and stream `lvs-<project_id>` `LogBatch` events into the bottom `Logs` dock!
   - Keep window title synced dynamically via `setWindowTitle`: e.g. `AER_YAHO — OpenHIGHWAY` (or `AER_YAHO* — OpenHIGHWAY` when unsaved, and `Layout — AER_YAHO` in detached windows).
7. **Preserve Existing Performance Invariants:**
   - Keep `Layout.tsx`'s 0ms offscreen canvas reprojection pan/zoom, non-dropping render pump, interactive LOD, and zero-extra-render Ruler (`R`) intact (ensuring `ResizeObserver` smoothly re-renders when dragging the `Layers` splitter or resizing a detached `Layout` window!).

---

## 5. Ownership Boundaries & Language Policy (`AGENTS.md`)
- **Claude (`feat/v035-docking-lvs-backend`):** Rust crates (`crates/**`, `apps/server`, `apps/desktop/src-tauri`, `apps/cli`). Never touches `apps/desktop/ui/**` or breaks `crates/openhighway-core/src/v035.rs`.
- **GPT (`feat/v035-docking-ui`):** `apps/desktop/ui/**` only. Never touches Rust files or `apps/desktop/ui/src/contracts/protocol.ts`.
- **Language Policy:** Write ALL commit messages, PR titles/descriptions, documentation updates, and code comments strictly in **English**.

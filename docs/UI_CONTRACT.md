# UI_CONTRACT.md — Frontend / Workbench UI Guide (for GPT)

You own the entire frontend workbench inside `apps/desktop/ui/`.

Do **not** modify Rust crates under `crates/` or `apps/server/`. All backend interactions MUST go through `src/transport/client.ts` and the strict mirrored types in `src/contracts/protocol.ts`.

---

## Development Modes (Zero Backend Friction)
`src/transport/client.ts` automatically selects the right transport at runtime:
1. **Tauri Desktop (`TauriTransport`)** — when running inside the Tauri v2 desktop window.
2. **Axum HTTP/WS (`HttpTransport`)** — when `cargo run -p openhighway-server` is running on `http://127.0.0.1:7420` (proxied via Vite `/api`).
3. **Standalone Mock (`MockTransport`)** — automatic fallback when no Rust backend is running, so you can build and visually polish every screen immediately with `npm run dev`.

---

## Target UX Vision (Vivado / Cadence ADE-Inspired Modern Workbench)

Build a crisp, dark-first, high-density engineering IDE with 5 core panels:

1. **Top Command Bar:**
   - Project switcher, PDK badge (`sky130hd` / `asap7` / `ihp-sg13g2`), Backend selector (`ORFS` / `LibreLane` / `SPICE`), Execution Target switcher (`Local` / `Docker` / `Lab SSH Server` with connection status pill).
   - Primary actions: **Run to GDSII**, **Run Selected Stage**, **Cancel**, and **Hardware Acceleration Status** badge (`dGPU` / `iGPU Unified` / `CPU Fallback`).

2. **Left Sidebar — Flow Navigator (DAG-Aware):**
   - Groups nodes by `FlowNode.group` (`Synthesis`, `Physical Design`, `Signoff & GDSII`, or `PVT Corners` for Analog).
   - Shows per-node `NodeStatus` icons (Pending / Running spinner / Succeeded / Warning / Failed) and elapsed duration.
   - Clicking a node offers **"Run up to here"** (`target_node_id`), viewing its logs, or inspecting its artifacts.

3. **Center Workspace Tabs:**
   - **Sources & Editor:** File tree (`Verilog`/`SystemVerilog`/`SDC`/`SPICE`) + lightweight **CodeMirror 6** editor (avoid heavy Monaco).
   - **Flow Config (Zero-Tcl Form):** Auto-rendered from `ConfigSchema` (respecting `advanced` toggle, units, min/max sliders, enum dropdowns) alongside a live read-only **Generated Native Config Preview** (`config.mk` + `constraint.sdc` or `config.json`) so users see the exact Git-friendly files being generated.
   - **PPA & Corner Dashboard:**
     - Digital KPI cards (`Die Area`, `Utilization`, `WNS / TNS`, `Fmax`, `Power`, `DRC / LVS / Antenna`) with red/amber/green pass states.
     - **Run-to-Run Comparison Table & Charts** (`RunRecord[]`) comparing e.g. `10ns` vs `8ns` runs.
     - Analog **PVT Corner Matrix Table** (`AnalogCornerMetrics[]`) with pass/fail indicators per corner.
   - **Layout Viewport (High-FPS Binary Canvas):**
     - Renders raw RGBA8 `Uint8ClampedArray` frames from `client.renderLayoutFrame(ViewportRequest)` onto an HTML `<canvas>` using `ImageData`.
     - Implements smooth mouse-wheel zoom, click-drag pan, zoom-to-fit, layer visibility toggles (from PDK layer list), and overlay jump-to-coordinates for DRC/Timing markers.
     - Also includes one-click buttons for external viewers (`OpenROAD GUI`, `KLayout`, `Surfer`, `Xschem`).

4. **Bottom Dock — Virtualized Console & Diagnostics:**
   - Tabs: `Live Logs`, `Warnings`, `Errors`, `Artifacts`.
   - **Performance Requirement:** MUST use virtualized list rendering (e.g., `@tanstack/react-virtual`) so 500,000+ log lines never lag the DOM.

---

## Hard Performance Rules
- **NEVER** request or store raw GDSII polygons in React state. Always send `ViewportRequest` and blit the returned binary RGBA buffer onto `<canvas>`.
- **NEVER** render unbounded log arrays directly as DOM nodes; always virtualize.
- Keep `npm run typecheck` (`tsc --noEmit`) and `npm run build` passing cleanly at every milestone.

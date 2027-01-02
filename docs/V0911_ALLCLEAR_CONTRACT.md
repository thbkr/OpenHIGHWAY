# OpenHIGHWAY v0.9.11 All-Clear Contract (Pre-v1.0.0 Final Sweep)

Status: **Locked** (Architect contract for parallel Backend/Tauri + Desktop UI implementation).

This contract locks the two lightweight desktop IPC touchpoints and specifies every remaining non-signing item from the Windows 11 and macOS M1 Pro QA reports so both tracks finish cleanly in parallel without conflicts.

---

## 1. Cross-Boundary Desktop IPC Contract (Tauri <-> UI)

No changes are required in `crates/openhighway-core/**` or `apps/desktop/ui/src/contracts/protocol.ts`.

### 1.1 Workspace Fallback Startup Notice (macOS #34)

- **Tauri command:** `get_startup_warning` (no arguments) -> `Option<String>` (`string | null` in TypeScript).
- **Semantics:**
  - `apps/desktop/src-tauri/src/launch.rs` returns `(PathBuf, Option<String>)` from `default_workspace(...)`. When the preferred Documents directory (or earlier candidates) could not be written and OpenHIGHWAY fell back to app-data or temp, the human-readable warning string (explaining which folder was not writable and which workspace path is being used instead) is stored in `DesktopState` in addition to `eprintln!`.
  - `get_startup_warning` returns `Some(message)` (or `None` when the preferred workspace succeeded).
  - HTTP server mode has no such fallback notice (`getStartupWarning?.()` is optional on `OpenHighwayClient` and returns `null` outside Tauri).
  - The Desktop UI queries `client.getStartupWarning?.()` once on mount and displays a dismissible amber notice banner so Finder-launched users see the fallback path clearly.

### 1.2 Native macOS `Edit > Undo` & `Edit > Redo` Routing (macOS #24)

- **Tauri window events (emitted on the focused window):**
  - `openhighway://edit-undo` (payload: `null` / empty)
  - `openhighway://edit-redo` (payload: `null` / empty)
- **Semantics:**
  - In `apps/desktop/src-tauri/src/quit.rs` (macOS menu setup), replace `PredefinedMenuItem::undo` and `PredefinedMenuItem::redo` inside the `Edit` submenu with custom menu items (`openhighway-undo` with accelerator `Cmd+Z`, `openhighway-redo` with accelerator `Cmd+Shift+Z`).
  - In `on_menu_event`, when `openhighway-undo` or `openhighway-redo` fires, emit `openhighway://edit-undo` or `openhighway://edit-redo` to the currently focused webview window (falling back to `MAIN_WINDOW`).
  - In the Desktop UI, listening to `openhighway://edit-undo` / `openhighway://edit-redo` routes cleanly to the active editor:
    1. If focus is inside a visible CodeMirror editor (`.cm-editor`), execute CodeMirror's `undo(view)` / `redo(view)` directly (so `Tab` indentation, `Option+Up/Down` line moves, and typing all undo/redo cleanly).
    2. Else if focus is inside a visible `<input>` or `<textarea>` (not `hidden`, not `inert`, not `display: none`), execute native `document.execCommand("undo" | "redo")`.
    3. Else if the active view is `Floorplan Editor` or `I/O Padring`, invoke the Floorplan/Padring `undo()` / `redo()` stack.
    4. Otherwise do nothing (never mutating hidden Sweep inputs or File Filter inputs).

---

## 2. Backend & Tauri Shell Scope (Claude)

Allowed paths: `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/remote-agent/**`, `apps/desktop/src-tauri/**`.
Forbidden paths: `crates/openhighway-core/**`, `apps/desktop/ui/**`, `docs/**`.

1. **Workspace fallback notice command (`launch.rs`, `main.rs`, `workspace.rs` — macOS #34):**
   - Return `(PathBuf, Option<String>)` from `launch::default_workspace` (or expose a companion helper keeping existing tests clean), store `startup_warning: Option<String>` in `DesktopState`, and register `#[tauri::command] pub fn get_startup_warning(...) -> Option<String>`. Add unit tests.
2. **macOS native `Edit > Undo` / `Edit > Redo` menu events (`quit.rs` — macOS #24):**
   - Replace `PredefinedMenuItem::undo` and `PredefinedMenuItem::redo` in the macOS `Edit` submenu with `openhighway-undo` (`Cmd+Z`) and `openhighway-redo` (`Cmd+Shift+Z`), emitting `openhighway://edit-undo` / `openhighway://edit-redo` to the focused window (falling back to `MAIN_WINDOW`). Add unit tests for menu construction / event routing.
3. **Persist and restore maximized window state (`native.rs`, `main.rs` — Windows):**
   - Persist main-window geometry (`{ "maximized": bool, "width": f64, "height": f64 }`) to `window_state.json` inside `app.path().app_config_dir()` (beside `recent.json`) on resize/move/close of `MAIN_WINDOW`.
   - On startup in `prepare_main_window`, restore saved non-maximized size (clamped via `fit_on_screen`) or call `window.maximize()` if `maximized` was `true`. Handle missing/corrupt `window_state.json` gracefully and add unit tests.
4. **DC sweep secondary source curve labels (`crates/openhighway-waveform/src/spice.rs` — macOS #30):**
   - When a SPICE `.raw` plot has `runs.len() > 1` (e.g., 2-source `.dc` sweep), detect the stepped secondary parameter variable among `self.variables[1..]` — a Real variable whose value is constant within every individual `run` (within relative/absolute tolerance) and takes distinct values across runs (preferring `voltage` / `current` variables).
   - Label curves using that variable and formatted step value (e.g. `v(out) (v(vdd)=1.6V)`, `v(out) (v(vdd)=1.8V)`) instead of opaque `v(out) [1]`, `v(out) [2]`, falling back to ` [i+1]` only when no stepped parameter variable exists. Add thorough unit tests.
5. **Prune unreferenced `macros/*/views-*` directories during `Clean Build` (`crates/openhighway-workspace` — macOS #43):**
   - When cleaning a project's workspace artifacts, safely remove any `macros/<name>/views-*` directory under the workspace that is NOT referenced by any `.ohw` manifest in that workspace (checking `macros[].{lef_path,gds_path,lib_path}` and `source_files` across all `.ohw` files in the workspace root so sibling projects are never harmed). Add unit tests.
6. **`openhighway sdc` missing source file consistency (`crates/openhighway-rtl/src/constraints/mod.rs`):**
   - Use `require_sources` (matching `check` and `cdc`) so missing Verilog source files in `openhighway sdc` return a clear `Source file is missing` error and non-zero exit code instead of `"The sources have no module..."` with exit code `0`. Add a unit/CLI test.

---

## 3. Desktop UI Scope (Codex)

Allowed paths: `apps/desktop/ui/**` (excluding `apps/desktop/ui/src/contracts/protocol.ts`).
Forbidden paths: `apps/desktop/ui/src/contracts/protocol.ts`, `crates/**`, `apps/desktop/src-tauri/**`, `docs/**`.
Do NOT modify `WaveViewer.tsx` or `Layout.tsx`'s core pan/zoom/reprojection rendering loops (the single Retina pixel-cap constant on `Layout.tsx:293` is explicitly authorized below).

1. **Display workspace fallback notice banner (`client.ts`, `App.tsx`, `ProjectManager` — macOS #34):**
   - Add optional `getStartupWarning?(): Promise<string | null>` on `OpenHighwayClient` (implemented via `invoke<string | null>("get_startup_warning")` in Tauri client, returning `null` in HTTP/mock clients).
   - Query once on startup and show a dismissible amber banner when non-null.
2. **Unified `openhighway://edit-undo` / `openhighway://edit-redo` dispatcher (`desktopInput.ts`, `Sources.tsx`, `FloorplanEditor.tsx`, `App.tsx` — macOS #24):**
   - Subscribe to Tauri `openhighway://edit-undo` and `openhighway://edit-redo` events on the window and route to the active editor per §1.2 (CodeMirror `undo`/`redo`, visible native `<input>`/`<textarea>`, or active Floorplan/Padring undo stack — never mutating hidden inputs).
3. **Preserve mixed CRLF/LF line endings per-line & display `"Mixed EOL"` indicator (`sourceText.ts`, `Sources.tsx` — Windows):**
   - Track per-line original endings when a source file contains both `\r\n` and `\n` so saving edits preserves untouched lines' original endings rather than silently rewriting the entire file to CRLF, and show a subtle `"Mixed EOL"` indicator in the editor bar (with optional click to normalize to LF/CRLF intentionally).
4. **`.f` filelist apply Undo (`Sources.tsx`, `SourceTools.tsx`, `App.tsx` — Windows):**
   - Hook `.f` filelist application into the existing `SettingsUndo` banner (`offerUndo` extended to support `source_files` snapshot) so clicking `Undo` immediately restores the previous `source_files` list in original order.
5. **Delete abandoned `macros/<name>/views-<uuid>` folder on macro-replace Undo (`FloorplanEditor.tsx`, `undoStack.ts` — macOS #43):**
   - Track newly created `views-<uuid>` target directories on macro-view replacement; if the user clicks `Undo` reverting that replacement, remove the unreferenced temporary `views-<uuid>` directory via `client.deleteWorkspaceEntry` (best-effort, non-blocking) so no orphan 710 KB directory remains.
6. **Raise Retina canvas pixel cap (`Layout.tsx:293` — macOS #9):**
   - Change the single cap constant `3072` -> `4096` in `Layout.tsx:293` (`Math.min(devicePixelRatio, 2, 4096 / Math.max(canvas.clientWidth, canvas.clientHeight))`) so full-screen MacBook Pro 16" / 4K scaled windows render at native 2x Retina sharpness without changing any camera, pan/zoom, or frame-rendering code.
7. **Status bar & `Device OP Inspector` long-text polish (`App.tsx`, `style.css` — macOS #48/#45):**
   - Ensure status bar job summary truncates cleanly with `text-overflow: ellipsis` and exposes the full text via `title` tooltip (no abrupt mid-character clipping like `Capacitance violatior`).
   - Keep long MOSFET instance names in `Device OP Inspector` readable on a single truncated line with `title` tooltip (or clean wrap at `.` boundaries) instead of breaking mid-word into 4 cramped lines.

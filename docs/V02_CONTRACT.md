# OpenHIGHWAY v0.2 Shared Contract (`Claude <-> GPT`)

This specification locks the exact HTTP routes, Tauri commands, and `.ohw` file semantics for **v0.2** so **Claude (Backend/Core/Tauri/Release)** and **GPT (UI)** can develop in parallel with zero field-name mismatches.

Shared Rust types live in `crates/openhighway-core/src/workspace.rs`, mirrored 1-to-1 in `apps/desktop/ui/src/contracts/protocol.ts`.

---

## 1. Dedicated Project File (`.ohw`) — Save vs Save As & Persistent Runs

- **Format:** Plain UTF-8 JSON wrapped in `ProjectFileEnvelope` (`{ "format_version": 1, "project": ProjectManifest }`).
- **Extension:** `.ohw` (default when saving/creating). Opening legacy `.json` bare `ProjectManifest` files MUST also succeed via `ProjectFileEnvelope::parse_json`.
- **CLI compatibility:** `openhighway run my_chip.ohw` (as well as `config`, `plan`) accepts both `.ohw` envelopes and legacy `.json`.
- **Atomic writes:** All project & source file writes MUST write to a temporary sibling file and atomically rename so crashes never corrupt files.
- **Persistent Run History:** Completed `RunRecord`s are automatically persisted to `.openhighway-work/<project_id>/runs.json` and returned whenever a project is opened (`OpenedProject.runs`) or queried via `GET /api/runs/{project_id}`.

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Open project (`.ohw`/`.json`) | `POST /api/project/open` `{ path }` | `open_project { path }` | `OpenedProject` |
| Save project (to bound path) | `POST /api/project/save` `{ path, project }` | `save_project { path, project }` | `SaveProjectResponse` |
| Save project as (new path) | `POST /api/project/save-as` `{ path, project }` | `save_project_as { path, project }` | `SaveProjectResponse` |
| List recent projects | `GET /api/project/recent` | `list_recent_projects` | `RecentProjectEntry[]` |
| List persisted runs | `GET /api/runs/{project_id}` | `list_runs { projectId }` | `RunRecord[]` |

---

## 2. Workspace File Manager (Save, Save As, Tree, Create, Rename, Delete)

- **Security:** Every path MUST be normalized and strictly jailed inside the active workspace root (`OPENHIGHWAY_WORKSPACE` / server CWD). Reject `..`, absolute escapes, and symlink escapes with HTTP `400`/`403`.
- **Save vs Save As (UI & Backend):**
  - **Save (`Ctrl+S`):** Writes active editor buffer to its current `path` via `write_workspace_file`; clears dirty dot. If untitled/unsaved, delegates to Save As.
  - **Save As (`Ctrl+Shift+S`):** Prompts for a new workspace-relative path (or native Tauri dialog in desktop mode), writes via `write_workspace_file`, and switches the active tab/path to the newly saved file (optionally adding it to `project.source_files`).

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| List directory tree | `GET /api/files/tree?dir=` | `list_workspace_tree { dir }` | `WorkspaceEntry[]` |
| Read text file | `GET /api/files/read?path=` | `read_workspace_file { path }` | `WorkspaceFileContent` |
| Write file (Save / Save As) | `PUT /api/files/write` `{ path, content, create_dirs? }` | `write_workspace_file { path, content, createDirs }` | `WriteFileResponse` |
| Create directory | `POST /api/files/mkdir` `{ path }` | `create_workspace_dir { path }` | `WorkspaceEntry` |
| Rename / move entry | `POST /api/files/rename` `{ from, to }` | `rename_workspace_entry { from, to }` | `WorkspaceEntry` |
| Delete file / directory | `DELETE /api/files?path=&recursive=` | `delete_workspace_entry { path, recursive }` | `{ deleted: true }` |

---

## 3. Environment Doctor & Starter Templates

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| Run Environment Doctor | `POST /api/doctor` `{ target, backend_id? }` | `run_doctor { target, backendId }` | `DoctorReport` |
| List starter templates | `GET /api/templates` | `list_templates` | `ProjectTemplateInfo[]` |
| Create project from template | `POST /api/templates/create` `{ template_id, destination_dir, project_name }` | `create_from_template { templateId, destinationDir, projectName }` | `OpenedProject` |

Built-in starter templates (materialized with real `.ohw` + runnable source files):
- `counter_sky130_orfs` — 8-bit Counter (ORFS, `sky130hd`)
- `counter_sky130_librelane` — 8-bit Counter (LibreLane, `sky130A`)
- `opamp_sky130_spice` — Two-Stage OpAmp PVT Sweep (`ngspice`, `sky130A`)

---

## 4. Intermediate Stage Checkpoints (`.def` Built-in Viewer + External Tools)

- **Built-in `.def` Viewer:** `LayoutStore::open(document_id)` accepts both `.gds` **and** `.def` files inside the workspace (e.g., `2_floorplan.def`, `3_place.def`, `4_cts.def`, `5_route.def`, `6_final.def`).
- `GET /api/viz/document?id=<path.def>` and `POST /api/viz/frame` work identically for `.def` and `.gds`.
- **Stage Checkpoints Discovery & External Viewers:**

| Action | HTTP Server | Tauri Command | Response |
| :--- | :--- | :--- | :--- |
| List stage checkpoints | `GET /api/project/{project_id}/checkpoints` | `list_checkpoints { projectId }` | `StageCheckpoint[]` |
| Launch external GUI viewer | `POST /api/viewer/open` `{ viewer, artifact_path }` | `open_external_viewer { viewer, artifactPath }` | `{ launched: true, command: string }` |

---

## 5. Tauri Desktop App Packaging & `.ohw` File Association (Backend / Release)

- Generate desktop icons (`icon.png`, `icon.ico`, `icon.icns`) in `apps/desktop/src-tauri/icons/`.
- Configure `bundle` + `fileAssociations` for `.ohw` (`application/vnd.openhighway.project+json`) in `apps/desktop/src-tauri/tauri.conf.json`.
- Handle CLI launch argument / OS file-open event (`openhighway-desktop path/to/my_chip.ohw`) so double-clicking a `.ohw` file opens it in the workbench immediately.
- Add Tauri desktop bundle build jobs (`.AppImage`/`.deb`, `.dmg`, `.msi`) to `.github/workflows/release.yml`.

### Opening a Project at Launch (needed by the UI)

| Action | Tauri Command | Response |
| :--- | :--- | :--- |
| Project file that the app was started with | `take_launch_project` | `string \| null`, an absolute path |

- The UI calls `take_launch_project` once it has loaded, and passes a returned path to `open_project`. Every path is returned only once, so a reloaded page does not open the project again.
- On macOS, a file can also be double-clicked while the app is running. The app then emits the Tauri event `launch-project` (no payload), after which the UI calls `take_launch_project` again.

---

## 6. Implementation Notes

- **File tree:** `WorkspaceEntry[]` is a flat list of everything below `dir`, parents before their contents and directories before files. `.git`, `.openhighway-work`, `.venv`, `node_modules`, `target` and links to directories are listed without their contents; pass one as `dir` to see inside. At most 20,000 entries.
- **Paths in desktop mode:** `open_project`, `save_project` and `save_project_as` return absolute paths, because projects can be anywhere. Paths of workspace files stay relative to the workspace, which may change with `open_project` and `create_from_template`: reload the file tree after these.
- **Save as:** `.ohw` is appended to a name without `.ohw` or `.json`. A file that is not a project is never replaced (`409`).
- **Runs** are sorted oldest first, so the latest is the last one.
- **HTTP errors:** `400` for invalid paths, `403` for links that lead out of the workspace, `404` for missing files, `409` if something exists already.
- **DEF layers:** wires use the GDSII layers of the PDK. Virtual ones are `10000/0` core area, `/1` fill and tap cells, `/2` cells, `/3` macros, `/4` pins.
- **Viewers** are started on the computer that the server or desktop app runs on. `open_road_gui` shows the `.odb` next to a `.def`, if there is one.

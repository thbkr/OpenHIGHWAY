# OpenHIGHWAY v1.1.0 Contract — GPU-Accelerated 3D IC Layout & DRC/Via Pillar Viewer

> **Status:** Locked Shared Contract (Final Rev 2 — Full GPU Shader-Uniform Interactivity, `2D | Split | 3D`, 3D Click Picking, & 3D IR Drop Heatmap Floor)  
> **Scope:**
> 1. **Physically Accurate PDK 3D Metal Stackups** (`sky130`, `ihp-sg13g2`, `gf180mcu`, `asap7`, `nangate45` + generic/DEF fallback) exposed via `LayoutStackInfo`.
> 2. **Native GPU-Accelerated 3D Instanced Box Renderer (`wgpu` + `Depth32Float`) with Zero-Reupload Shader Uniforms** (`camera`, `z_scale`, `explode_factor`, `clip`, `dim_non_vias`, and 128-bit `layer_visibility_mask` all evaluated on GPU without rebuilding/re-uploading buffers!) + **Multi-Threaded CPU Z-Buffer Fallback (`rayon`)** with `interactive` fast-preview LOD.
> 3. **Interactive Cross-Section Slicing (X/Y/Z with Cut-Face Highlight), Z-Exaggeration, Exploded Stack View, X-Ray Via Isolation, 3D Signoff Beacons, and 3D IR Drop / Dynamic IR Drop / Congestion Heatmap Floor Projection**.
> 4. **3D Ray-Box Click Picking (`pick_layout_3d`)** and **Vertical Via Pillar Detection & Single-Cut EM/Yield Risk Analyzer (`analyze_via_pillars`)** with 1-click 3D camera fly-to and ROI zoom.
> 5. **`2D | Split (2D+3D) | 3D` Layout Experience** inside `GDS/DEF Viewer` with 2D-canvas ROI box indicator, interactive 3D Axis Gizmo, native 3D PNG Snapshot Export, and headless CLI (`openhighway layout3d`, `openhighway via-pillars`).

---

## §0. Shared Wire Contract (Locked — Do Not Modify Without Architect Approval)

Shared Rust types live in:
- `crates/openhighway-core/src/v110.rs` (re-exported from `openhighway-core`)

Mirrored 1:1 in:
- `apps/desktop/ui/src/contracts/protocol.ts`

### §0.1 Locked Types

| Type | Fields / Variants |
|---|---|
| `LayerMaterial3d` | `"substrate" \| "well" \| "diffusion" \| "poly" \| "contact" \| "via" \| "metal" \| "mim" \| "passivation" \| "boundary" \| "other"` |
| `StackLayer3d` | `gds_layer`, `gds_datatype`, `name`, `category`, `material`, `z_min_um`, `z_max_um`, `thickness_um`, `color_hex`, `opacity`, `stack_order`, `connects_layers?: [string, string]` |
| `LayoutStackInfo` | `document_id`, `pdk?`, `stack_source` (`"pdk_builtin" \| "generic_inferred"`), `total_height_um`, `layers: StackLayer3d[]` |
| `Projection3d` | `"perspective" \| "orthographic"` |
| `Camera3d` | `target_um: [f64; 3]`, `yaw_deg`, `pitch_deg`, `distance_um`, `fov_deg` (default `38.0`), `projection` (default `"perspective"`) |
| `ClipPlanes3d` | `x_min_frac`, `x_max_frac`, `y_min_frac`, `y_max_frac`, `z_min_frac`, `z_max_frac` (all normalized `0.0..=1.0`) |
| `Render3dOverlayBox` | `id`, `kind`, `bounds_um: [f64; 4]`, `z_min_um?`, `z_max_um?`, `layer_hint?`, `color_hex?` |
| `Viewport3dRequest` | `document_id`, `width_px`, `height_px`, `roi_bounds_um?`, `camera`, `visible_layers`, `z_scale` (default `6.0`), `explode_factor` (default `0.0`), `show_substrate` (default `true`), `dim_non_vias` (default `false`), `clip?`, `overlay_boxes`, `show_document_overlays` (default `false`), `interactive` (default `false`), `heatmap?: LayoutHeatmap` |
| `Pick3dRequest` | `viewport: Viewport3dRequest`, `x_px`, `y_px`, `project_id?` |
| `Pick3dHit` | `kind`, `layer_name`, `gds_layer?`, `gds_datatype?`, `material?`, `bounds_um`, `z_min_um`, `z_max_um`, `hit_point_um`, `overlay_id?`, `instance_name?`, `cell_type?`, `nets` |
| `Pick3dResponse` | `document_id`, `x_px`, `y_px`, `hit?: Pick3dHit` |
| `ViaPillarRequest` | `document_id`, `roi_bounds_um?`, `min_stack_depth?`, `max_pillars?` |
| `ViaPillar` | `id`, `bounds_um`, `center_um`, `z_min_um`, `z_max_um`, `stack_depth`, `via_layers`, `bottom_metal?`, `top_metal?`, `cut_counts`, `single_cut_risk` |
| `ViaPillarResponse` | `document_id`, `pdk?`, `analyzed_bounds_um`, `total_via_shapes_scanned`, `total_pillars_found`, `single_cut_pillar_count`, `max_stack_depth`, `truncated`, `pillars`, `warnings` |
| `SaveLayout3dPngRequest` | `viewport: Viewport3dRequest`, `output_path: String` |
| `SaveLayout3dPngResponse` | `output_path`, `width_px`, `height_px`, `bytes_written`, `backend_name`, `rendered_primitives` |

### §0.2 HTTP Routes, Tauri Commands & CLI Subcommands

| Operation | HTTP (`apps/server`) | Tauri (`apps/desktop/src-tauri`) | Request → Response |
|---|---|---|---|
| Resolve PDK 3D stackup | `GET /api/viz/stack?id=<doc_id>` | `get_layout_stack(document_id: String)` | `LayoutStackInfo` |
| Render 3D RGBA8 frame | `POST /api/viz/render3d` | `render_layout_3d_frame(req: Viewport3dRequest)` | `Viewport3dRequest` → raw RGBA8 binary (`application/octet-stream`, headers `x-frame-width`, `x-frame-height`, `x-render-backend`, `x-rendered-primitives`) |
| 3D ray-box click pick | `POST /api/viz/pick3d` | `pick_layout_3d(req: Pick3dRequest)` | `Pick3dRequest` → `Pick3dResponse` |
| Analyze vertical Via Pillars | `POST /api/viz/via-pillars` | `analyze_via_pillars(req: ViaPillarRequest)` | `ViaPillarRequest` → `ViaPillarResponse` |
| Export 3D PNG (Web binary) | `POST /api/viz/render3d/png` | — | `Viewport3dRequest` → raw PNG binary (`image/png`, headers `x-frame-width`, `x-frame-height`, `x-render-backend`, `x-rendered-primitives`) |
| Export 3D PNG (Desktop atomic save) | — | `save_layout_3d_png(req: SaveLayout3dPngRequest)` | `SaveLayout3dPngRequest` → `SaveLayout3dPngResponse` |
| Headless 3D snapshot CLI | `openhighway layout3d <layout> --out <png> [options]` | — | Renders 3D PNG to `--out`; supports `--json` |
| Headless Via Pillar CLI | `openhighway via-pillars <layout> [options]` | — | Prints summary or JSON (`--json`) |

---

## §1. Backend Scope (`feat/v110-3d-layout-backend`)

**Allowed paths:** `crates/**` (excluding `crates/openhighway-core/**`), `apps/cli/**`, `apps/server/**`, `apps/desktop/src-tauri/**`.  
**Protected paths (DO NOT touch):** `crates/openhighway-core/**`, `apps/desktop/ui/**`.

### §1.1 PDK 3D Metal Stackups (`crates/openhighway-viz-core/src/stack3d.rs`)
1. Build physically grounded 3D process stack definitions (`z_min_um`, `z_max_um`, `material`, `opacity`, `stack_order`, `connects_layers`) for all 5 supported PDK families:
   - **SKY130 (`"sky130"`):** `dnwell`/`nwell`/`pwell` (`0.00–0.20`), `diff`/`tap` (`0.20–0.32`), `poly` (`0.32–0.50`), `licon1` (`0.32–0.94`, connects `["poly", "li1"]`), `li1` (`0.94–1.04`), `mcon` (`1.04–1.38`, connects `["li1", "met1"]`), `met1` (`1.38–1.74`), `via` (`1.74–2.01`, connects `["met1", "met2"]`), `met2` (`2.01–2.37`), `via2` (`2.37–2.79`, connects `["met2", "met3"]`), `met3` (`2.79–3.64`), `via3` (`3.64–4.03`, connects `["met3", "met4"]`), `met4` (`4.03–4.88`), `via4` (`4.88–5.39`, connects `["met4", "met5"]`), `met5` (`5.39–6.65`), `capm`/`cap2m` (`LayerMaterial3d::Mim`), `rdl` (`7.00–9.00`).
   - **IHP SG13G2 (`"ihp-sg13g2"`):** `Substrate`/`NWell`/`PWell` (`0.00–0.20`), `Activ` (`0.20–0.35`), `GatPoly` (`0.35–0.51`), `Cont` (`0.35–1.15`, `["GatPoly", "Metal1"]`), `Metal1` (`1.15–1.57`), `Via1` (`1.57–2.11`, `["Metal1", "Metal2"]`), `Metal2` (`2.11–2.60`), `Via2` (`2.60–3.14`, `["Metal2", "Metal3"]`), `Metal3` (`3.14–3.63`), `Via3` (`3.63–4.17`, `["Metal3", "Metal4"]`), `Metal4` (`4.17–4.66`), `Via4` (`4.66–5.20`, `["Metal4", "Metal5"]`), `Metal5` (`5.20–5.69`), `MIM`/`Vmim`, `TopVia1` (`5.69–6.54`, `["Metal5", "TopMetal1"]`), `TopMetal1` (`6.54–8.54`, 2.0 µm RF metal), `TopVia2` (`8.54–11.34`, `["TopMetal1", "TopMetal2"]`), `TopMetal2` (`11.34–14.34`, 3.0 µm RF metal).
   - **GF180MCU (`"gf180mcu"`):** `DNWELL`/`Nwell`/`LVPWELL`, `COMP`, `Poly2`, `Contact`, `Metal1`, `Via1`, `Metal2`, `Via2`, `Metal3`, `Via3`, `Metal4`, `Via4`, `Metal5`, `Via5`, `MetalTop`.
   - **ASAP7 (`"asap7"`):** FinFET BEOL stack in realistic nanometer-scale µm (`Well`, `Fin`, `Active`, `Gate`, `LIG`/`LISD`, `V0`, `M1`, `V1`, `M2`, `V2`, `M3`, `V3`, `M4`, `V4`, `M5`, `V5`, `M6`, `V6`, `M7`, `V7`, `M8`, `V8`, `M9`, `V9` with progressive thickness from `0.036 µm` at M1 up to `0.50 µm` at M9).
   - **Nangate45 (`"nangate45"`):** `pwell`/`nwell`, `active`, `poly`, `contact`, `metal1`, `via1` .. `metal10`, `via10`.
   - **Generic / DEF Fallback (`stack_source = "generic_inferred"`):** Deterministic monotonic Z-levels assigned by `Category` (`Boundary` at `0.0`, DEF `Cells` / `Macros` as solid 3D blocks at `0.05–0.85 µm` and `0.05–1.35 µm` respectively so pre-GDS DEF checkpoints like `3_place.def` and `5_route.def` look crisp in 3D, `Device` next, then interleaved `Routing` and `Via` layers sorted by `(gds_layer, gds_datatype)`).
2. Add `LayoutDocument::stack_info(&self) -> LayoutStackInfo` returning every layer present in the document ordered bottom-to-top by `stack_order`, with `total_height_um >= 1.0`.
3. Give `Boundary` / `Well` layers low default opacity (`0.25–0.40`) while keeping `Metal` (`0.92`) and `Via`/`Contact` (`1.0`) vivid.

### §1.2 3D Scene Extraction, Shader-Uniform Caching, Heatmap Floor & Overlay Projection (`crates/openhighway-viz-core/src/scene3d.rs`)
1. Define GPU-uploadable **physical (unscaled, unexploded, unclipped)** `SceneBox3d`:
   ```rust
   #[repr(C)]
   #[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
   pub struct SceneBox3d {
       /// Physical `[min_x - origin_x, min_y - origin_y, z_min_um]` (before z_scale/explode/clip).
       pub min_xyz: [f32; 3],
       /// Physical `[max_x - origin_x, max_y - origin_y, z_max_um]` (before z_scale/explode/clip).
       pub max_xyz: [f32; 3],
       /// Base RGBA8 color (non-premultiplied).
       pub color: [u8; 4],
       /// Packed metadata:
       /// - bits 0..8: `layer_index` (`0..=127` index into `LayoutStackInfo.layers`, used for
       ///   GPU visibility bitmask & explode offset; `255` = always visible non-stack box)
       /// - bit 8 (`0x100`): `BIT_VIA` (via/contact — never dimmed in X-Ray mode)
       /// - bit 9 (`0x200`): `BIT_OVERLAY` (DRC/Antenna/Via-Pillar beacon — emissive highlight)
       /// - bit 10 (`0x400`): `BIT_SUBSTRATE` (silicon die floor slab)
       /// - bit 11 (`0x800`): `BIT_HEATMAP` (3D IR Drop / Congestion floor cell)
       pub flags: u32,
   }
   ```
2. **Zero-Reupload 3-Bucket Geometry Cache (`Scene3dGeometry`):**
   - Split extracted boxes into 3 buckets so **toggling `dim_non_vias`, `visible_layers`, `z_scale`, `explode_factor`, `clip`, `show_substrate`, `overlay_boxes`, or `heatmap` NEVER re-extracts GDSII or re-uploads main GPU vertex buffers**:
     1. `via_boxes: Vec<SceneBox3d>` (contacts & vias — always drawn in opaque pass)
     2. `solid_boxes: Vec<SceneBox3d>` (metals, devices, DEF cells/macros — drawn in opaque pass when `!dim_non_vias`, or translucent X-ray pass with muted slate/low alpha when `dim_non_vias`)
     3. `translucent_boxes: Vec<SceneBox3d>` (wells, boundaries — always drawn in translucent pass)
   - Cache `Arc<Scene3dGeometry>` in `LayoutDocument` (LRU capacity 4) keyed ONLY on `(roi_bounds_quantized, lod_tier)` where `lod_tier` is `Full` (`MAX_3D_BOXES = 400_000`) or `InteractiveCpu` (`MAX_3D_BOXES_INTERACTIVE_CPU = 40_000` when `req.interactive == true` and caller requests CPU fast-preview, or simply extract `Full` once when GPU is active and only use `InteractiveCpu` budget on CPU fallback!).
     - Even cleaner: `extract_scene_3d(&self, req: &Viewport3dRequest, max_boxes: usize) -> Result<Viewport3dScene>` so `WgpuBackend` always uses `400_000` (cached once!) while `CpuTileBackend` passes `40_000` when `req.interactive == true` and `400_000` on settle!
3. **Render Parameters Carried in `Viewport3dScene` (evaluated on GPU via uniform buffer and identically on CPU):**
   - `z_scale: f32` (clamped `[1.0, 30.0]`)
   - `explode_step_um: f32` (`explode_factor * (total_height_um / layer_count.max(1)).max(0.25)`)
   - `clip_min_xyz: [f32; 3]`, `clip_max_xyz: [f32; 3]` (in local origin-shifted coordinates, derived from `ClipPlanes3d` over `roi_bounds_um` and `[0.0, max_exploded_z]`)
   - `layer_visibility_mask: [u32; 4]` (128-bit bitmask built from `req.visible_layers`; empty `visible_layers` sets all bits to `1`)
   - `dim_non_vias: bool`
   - `substrate_box: Option<SceneBox3d>` (when `show_substrate == true`, thin slab from `z = -0.35` to `z = 0.0` covering ROI)
   - `heatmap_boxes: Vec<SceneBox3d>` (when `req.heatmap` is `Some(hm)`, projects non-empty heatmap grid cells intersecting `roi_bounds_um` into flat colored tiles at `z = 0.01..0.04` right above the substrate using a clean thermal blue→cyan→yellow→red ramp!)
   - `overlay_boxes: Vec<SceneBox3d>` (from `req.overlay_boxes` + `.markers.json` when `show_document_overlays == true`, resolving Z from explicit bounds, `layer_hint`, or full stack; enforcing minimum XY footprint `(roi_max_span * 0.012).max(0.15)` µm).

### §1.3 GPU Instanced 3D Renderer & CPU Z-Buffer Fallback (`crates/openhighway-renderer`)
1. Extend `RenderBackend` trait with:
   ```rust
   fn prefers_interactive_lod(&self) -> bool { false } // true on CpuTileBackend / fallen-back GpuWithFallback
   fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame>;
   ```
2. **`WgpuBackend` 3D Pipeline (`crates/openhighway-renderer/src/gpu3d.rs` + `boxes3d.wgsl`):**
   - Instanced unit cube (36 vertices, 6 outward-facing faces with normal and local face UV `[0..1, 0..1]`).
   - `Depth32Float` depth attachment (`CompareFunction::Less`), `cull_mode: Some(wgpu::Face::Back)`.
   - **Vertex shader (`boxes3d.wgsl`) evaluates ALL dynamic view controls from `Render3dUniform` with ZERO buffer re-upload:**
     - Checks `layer_visibility_mask` bit for `layer_index = flags & 0xFFu` (if hidden, collapses vertex to degenerate zero-area clip position).
     - Applies `explode_step * f32(layer_index)` (for stack layers) and multiplies Z by `z_scale`.
     - Clamps box `min_xyz..max_xyz` against `clip_min_xyz..clip_max_xyz` (if inverted/empty on any axis, discards by collapsing; records whether the current face lies on an active clip plane via a fragment attribute `cut_face: f32`).
   - **Fragment shader (`boxes3d.wgsl`) CAD-grade visuals:**
     - Directional key light + cool fill light + hemisphere ambient + subtle height-based depth gradient (lower layers slightly deeper, top metals/vias crisper).
     - Subtle procedural edge bevel darkening near face UV edges (`0.0`/`1.0`) for non-overlay/non-heatmap boxes.
     - **FIB/SEM Cut-Face highlight:** when `cut_face > 0.5`, applies a crisp luminous rim along the sliced cross-section boundary so clipped metal traces pop clearly.
     - **X-Ray mode pass:** when drawing `solid_boxes` with `dim_non_vias`, desaturates and applies `alpha = 0.16` with `depth_write_enabled: false` + `ALPHA_BLENDING`.
   - **LRU GPU Buffer Cache** keyed by `Scene3dGeometry.id` storing `(via_buf, solid_buf, translucent_buf)`.
3. **`CpuTileBackend::render_3d` (`crates/openhighway-renderer/src/cpu3d.rs`):**
   - Multi-threaded `rayon` software Z-buffer rasterizer applying the **exact same transform (`layer_visibility_mask`, `explode_step`, `z_scale`, `clip_min/max`, `view_proj`, directional lighting, X-ray dimming, heatmap floor, and overlay beacons)** in parallel horizontal bands.
   - Overrides `prefers_interactive_lod() -> true` so callers pass the fast interactive box budget (`40_000`) while dragging on CPU-only machines and full `400_000` on settle.
4. **PNG Encoding (`crates/openhighway-renderer/src/picture.rs`):**
   - Expose `pub fn encode_png(frame: &RenderedFrame) -> Result<Vec<u8>>`.

### §1.4 3D Ray-Box Click Picking (`crates/openhighway-viz-core/src/pick3d.rs`)
1. Implement `LayoutDocument::pick_3d(&self, req: &Pick3dRequest, placed: Option<&PlacedDesign>) -> Result<Pick3dResponse>`:
   - Construct the exact world-space camera ray through `(req.x_px, req.y_px)` matching `Viewport3dScene`'s perspective or orthographic projection.
   - Transform each active box in the cached `Scene3dGeometry` (plus `overlay_boxes` and optional `substrate_box`) through the exact same `layer_visibility_mask`, `explode_step`, `z_scale`, and `clip` bounds, and perform slab ray-AABB intersection to find the closest hit (`t > 0`).
   - Prefer visible `overlay_boxes` (DRC/Via Pillar beacons) or closest solid/via geometry (`via_boxes` and `solid_boxes`; ignore dimmed X-ray non-vias if a via is hit closer, or pick closest visible opaque/overlay hit first, falling back to translucent/substrate).
   - Map back to unexaggerated physical `[x, y, z]` (`hit_point_um`), `layer_name`, `(gds_layer, gds_datatype)`, `material`, `overlay_id`, and optionally enrich `instance_name`, `cell_type`, `nets` from `PlacedDesign` (when the document is a DEF or matching project DEF is available).

### §1.5 Vertical Via Pillar Analyzer (`crates/openhighway-viz-core/src/via_pillars.rs`)
1. Implement `LayoutDocument::analyze_via_pillars(&self, req: &ViaPillarRequest) -> Result<ViaPillarResponse>`:
   - Collect all `Via` / `Contact` layers from `self.stack_info()`, sorted bottom-to-top.
   - If `< 2` via layers exist, return empty `pillars` with an informational warning.
   - Extract full-detail via rectangles inside `analyzed_bounds_um` (`MAX_VIA_SHAPES = 250_000`, setting `truncated = true` + warning if exceeded).
   - Connect via cuts across adjacent via levels `(level k, level k+1)` whose XY boxes overlap after expanding by `STACK_TOLERANCE_UM = 0.15` µm (and cluster adjacent cuts within `0.25` µm on the same level).
   - Emit connected components with `stack_depth >= min_stack_depth` (default `2`), populated with `bounds_um`, `center_um`, `z_min_um..z_max_um`, `via_layers`, `bottom_metal`, `top_metal`, `cut_counts`, `single_cut_risk = cut_counts.iter().any(|&c| c <= 1)`.
   - Sort deterministically by `(Reverse(stack_depth), Reverse(single_cut_risk), center_um[0], center_um[1])`, cap at `max_pillars` (`200`, clamped `1..=1000`), assign `"vp-1"`, `"vp-2"`, ...

### §1.6 Server, Tauri, and CLI Integration
1. **`apps/server`:** `GET /api/viz/stack`, `POST /api/viz/render3d`, `POST /api/viz/pick3d`, `POST /api/viz/via-pillars`, `POST /api/viz/render3d/png`.
2. **`apps/desktop/src-tauri`:** `get_layout_stack`, `render_layout_3d_frame`, `pick_layout_3d`, `analyze_via_pillars`, `save_layout_3d_png` (atomic write via temp file + rename).
3. **`apps/cli`:** `openhighway layout3d <layout> --out <png> [...]` and `openhighway via-pillars <layout> [...]`, both honoring v0.9.17 `--json` error parity (`{"error": "..."}` to stdout + exit code `1`).

---

## §2. Frontend Scope (`feat/v110-3d-layout-ui`)

**Allowed paths:** `apps/desktop/ui/**` (EXCLUDING `apps/desktop/ui/src/contracts/protocol.ts` and `apps/desktop/ui/src/WaveViewer.tsx`).  
**CRITICAL INVARIANT:** Do **NOT** modify the existing 2D `Frame` component's pan/zoom reprojection loop in `apps/desktop/ui/src/Layout.tsx`. Keep all 3D rendering, camera math, axis gizmo, and inspector logic cleanly isolated in new files (`Layout3DViewer.tsx`, `layout3dCamera.ts`, `layout3dGizmo.tsx`, `layout3d.css`) and keep edits to `Layout.tsx` / `LayoutSignoff.tsx` / `signoffCanvas.ts` minimal and surgical.

### §2.1 Client Transport & Mock Client (`transport/client.ts`, `transport/mockClient.ts`)
1. Add to `OpenHighwayClient`:
   - `getLayoutStack(documentId: string): Promise<LayoutStackInfo>`
   - `renderLayout3dFrame(req: Viewport3dRequest): Promise<Uint8ClampedArray>`
   - `pickLayout3d(req: Pick3dRequest): Promise<Pick3dResponse>`
   - `analyzeViaPillars(req: ViaPillarRequest): Promise<ViaPillarResponse>`
   - `exportLayout3dPng(req: Viewport3dRequest, suggestedName: string): Promise<{ saved: boolean; path?: string; bytes?: number }>`
     - **TauriTransport:** Native save dialog (`.png`) + `save_layout_3d_png`.
     - **HttpTransport:** `POST /api/viz/render3d/png` + Blob download.
     - **MockTransport:** Realistic SKY130 `LayoutStackInfo`, live projected 3D stacked-metal/via/heatmap/overlay RGBA8 canvas renderer responding to camera/z-scale/explode/clip/dim/visible_layers/heatmap/overlays, deterministic `pickLayout3d` hit lookup, realistic `ViaPillarResponse` (3+ synthetic via pillars with at least 1 `single_cut_risk: true`), and simulated PNG export.

### §2.2 `2D | Split (2D+3D) | 3D` Mode & Seamless 2D ↔ 3D Sync (`Layout.tsx`, `LayoutSignoff.tsx`, `signoffCanvas.ts`)
1. Inside `GDS/DEF Viewer` (enabled for **both Digital and Analog/Mixed-Signal** projects whenever a `.gds`, `.oas`, `.def`, or `demo_soc` layout is open), add a compact 3-way view toggle right in the viewer strip:
   - **`2D`** (default — existing 2D viewer, 100% unchanged rendering loop)
   - **`Split`** (side-by-side **2D GDS on left + 3D Stack Viewer on right**, automatically hidden/disabled when viewport width `< 1040px` or collapsed cleanly to prevent horizontal overflow at `900px`!)
   - **`3D`** (full-width 3D Stack Viewer)
2. **2D ↔ 3D ROI Sync & 2D ROI Box Indicator:**
   - In `Split` mode (and when jumping from `2D` → `3D`), pass an optional `roiHighlight?: [number, number, number, number]` into `signoffCanvas.ts` (`SignoffScene`) so the 2D overlay canvas draws a crisp cyan dashed rectangle showing the exact XY region currently displayed in 3D!
   - Provide a **`Sync 2D → 3D`** button in `Split` mode (and `View in 3D` in `2D` mode) that sets the 3D viewer's `roi_bounds_um` to the current 2D viewport bounds (when zoomed in beyond `1.15×`, else full die).
   - Clicking a **`3D`** jump button on any DRC/Antenna/Timing marker in `LayoutSignoff.tsx` switches to `Split` (if wide enough) or `3D` and flies the 3D camera + tight ROI (`±15 µm`, clamped to die bounds) directly onto that violation!

### §2.3 Interactive 3D Viewport & Axis Gizmo (`Layout3DViewer.tsx`, `layout3dCamera.ts`, `layout3dGizmo.tsx`, `layout3d.css`)
1. **Pointer, Click-Pick & Keyboard Controls:**
   - Left-drag (`> 4px` movement): Orbit `yaw_deg` and `pitch_deg` (clamped `[2, 89]`).
   - Left-click (`<= 4px` movement, no modifiers): Calls `client.pickLayout3d({ viewport, x_px, y_px, project_id })` and displays the picked metal/via/overlay/instance card in the sidebar (and highlights the picked box as an `"inspect_hit"` overlay!).
   - Right-drag (suppressing context menu) or Shift+Left-drag: Pan `target_um[0..2]` parallel to XY plane.
   - Mouse wheel: Smooth zoom of `distance_um`.
   - Keyboard shortcuts when 3D pane is focused: `1` Iso, `2` Top, `3` X-Cut, `4` Y-Cut, `5` Low, `P` Persp/Ortho, `X` X-Ray Vias, `0`/`F` Fit.
2. **Interactive SVG Orientation Axis Gizmo (`layout3dGizmo.tsx`):**
   - Lightweight floating SVG gizmo in the bottom-left corner of the 3D canvas projecting live `X`, `Y`, `Z` axes from `(yaw_deg, pitch_deg)` with clickable axis chips (`+Z` → Top, `+X` → X-Cut, `+Y` → Y-Cut, `Iso` → Isometric) + subtle HUD readout (`Z 6× · ROI 40×40 µm`).
3. **Coalesced Frame Streaming:**
   - Single in-flight pump (`inFlight` + `dirty` flag): during drag or slider scrub sends `interactive: true` at reduced resolution (`0.55×`, max `900px`), and `120ms` after interaction settles sends one crisp `interactive: false` full-resolution frame.
4. **Compact Responsive 3D Toolbar (`0px` horizontal overflow at 900/1280/1440/1600px):**
   - Presets (`Iso`, `Top`, `X-Cut`, `Y-Cut`, `Low`), `Persp`/`Ortho`, `Z-Scale` (`1×`–`20×`), `Explode` (`0%`–`200%`), `X-Ray Vias`, `Substrate`, `Full Die` ROI reset (when in sub-ROI), `Fit`, and `Export PNG`.

### §2.4 Right 3D Inspector Sidebar (`Layout3DViewer.tsx`)
1. **3D Picked Element Card** (shown when user clicks a 3D shape/via/beacon): layer name, GDS `(layer/dt)`, material, Z elevation (`z_min–z_max µm`), XY bounds, hit coordinate, optional `overlay_id` / `instance_name` / `nets`, plus `Clear` button.
2. **Cross-Section Slicer:** `X`, `Y`, `Z` min/max sliders (`0–100%`) + `Reset Slice`.
3. **Via Pillar Inspector:** `Scan Via Pillars`, summary counts + `Single-cut risks` badge, `Highlight Pillars` toggle, `Single-cut only` filter, clickable pillar list flying 3D camera + tight ROI (`±8 µm`) directly onto any pillar.
4. **3D Signoff & IR Drop Floor Overlays:**
   - Master `Show 3D Markers` + `DRC` / `Antenna` / `Timing` checkboxes + clickable violation fly-to list (extracts layer hints from marker rule/label/details).
   - **3D Floor Heatmap selector** (`None`, `IR Drop`, `Dynamic IR Drop`, `Congestion`, `Density` — populated from existing `LayoutSignoffOverlays.heatmaps` + live `dynamicMap`!) passing the selected `LayoutHeatmap` into `Viewport3dRequest.heatmap`!
5. **PDK 3D Metal Stack Legend:**
   - Detected PDK badge (`SKY130`, `IHP SG13G2`, `GF180MCU`, `ASAP7`, `Nangate45`, `Generic`), total stack height (µm), quick presets (`All`, `Metals + Vias`, `Vias Only`, `Devices`), top-to-bottom physical stack list with color swatch, Z range, thickness, and visibility checkbox.

---

## §3. Verification Gates

### Backend (`feat/v110-3d-layout-backend`)
1. `cargo test --workspace` — 0 failures, 0 warnings (must cover all 5 PDK stacks + generic/DEF fallback, GPU shader-uniform parameters & zero-reupload geometry cache, `CpuTileBackend::render_3d` pixel verification including cut-plane clipping, X-ray dimming, heatmap floor, and overlays, `WgpuBackend` 3D pipeline compilation with `--features gpu`, `pick_3d` ray-box picking, `analyze_via_pillars` multi-level stacking & `single_cut_risk`, PNG encoding, all 5 HTTP routes, and CLI `layout3d` & `via-pillars` `--json` success/error tests).
2. `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` — 0 failures, 0 warnings.

### Frontend (`feat/v110-3d-layout-ui`)
1. `npm run typecheck` — 0 errors.
2. `npm run build` — 0 chunk-size warnings.
3. All Node unit tests pass (including new `v110.test.mjs`).
4. All Chromium E2E regression scripts pass (including new 3D Layout, Split 2D+3D, Click Pick, Heatmap Floor & Via Pillar E2E script).
5. `0px` horizontal overflow at `900px`, `1280px`, `1440px`, and `1600px`.
6. `0` extra 2D Layout renders; 2D pan/zoom reprojection preserved; `0` case-insensitive filename collisions.

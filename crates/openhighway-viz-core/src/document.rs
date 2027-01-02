use openhighway_core::{CoreError, LayoutStackInfo, OverlayMarker, Result, ViewportRequest};
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::color::{default_layer_color, paint_order};
use crate::def::{self, TechSizes};
use crate::gds::{self, Library, RawCell};
use crate::geometry::{Bounds, DbuRect, EMPTY};
use crate::hierarchy::{Hierarchy, PIXELS_PER_DETAIL, Query};
use crate::pdk::{Category, LayerNames, Pdk};
use crate::scene::{SceneGeometry, SceneRect, ScreenTransform, ViewportScene, validate_viewport};
use crate::scene3d::GeometryCache;
use crate::store::DEMO_DOCUMENT_ID;
use crate::{compressed, oasis, overlay};

/// Beyond this, small shapes are merged more aggressively instead.
const MAX_SCENE_RECTS: usize = 1_500_000;
/// Scenes kept for going back and forth between a few zoom levels.
const CACHED_SCENES: usize = 6;
/// Size of the region units in pixels, see [`SceneKey`].
const TILE_PX: f64 = 256.0;

/// The kinds of files that can be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Gds,
    Oasis,
    Def,
}

impl Format {
    /// By the extension. None for all other files. GDSII and OASIS files may be compressed: `chip.gds.gz`.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        if extension == "gz" {
            let inner = Self::of(Path::new(path.file_stem()?));
            return inner.filter(|format| *format != Self::Def);
        }
        match extension.as_str() {
            "gds" | "gdsii" => Some(Self::Gds),
            "oas" | "oasis" => Some(Self::Oasis),
            "def" => Some(Self::Def),
            _ => None,
        }
    }

    /// What clients call it.
    fn as_str(self) -> &'static str {
        match self {
            Self::Gds => "gds",
            Self::Oasis => "oasis",
            Self::Def => "def",
        }
    }
}

/// In-memory indexed layout document.
#[derive(Debug)]
pub struct LayoutDocument {
    pub id: String,
    pub top_cell: String,
    pub bounds_um: [f64; 4],
    pub overlays: Vec<OverlayMarker>,
    pub(crate) hierarchy: Hierarchy,
    pdk: Option<&'static Pdk>,
    layer_names: BTreeMap<(u16, u16), String>,
    format: Format,
    scenes: Mutex<VecDeque<(SceneKey, Arc<SceneGeometry>)>>,
    pub(crate) scenes_3d: GeometryCache,
    /// Resolved when it is needed for the first time.
    stack: OnceLock<LayoutStackInfo>,
}

/// What a client needs to know to show a document.
#[derive(Debug, Clone, Serialize)]
pub struct LayoutInfo {
    pub document_id: String,
    pub top_cell: String,
    pub bounds_um: [f64; 4],
    /// In painting order.
    pub layers: Vec<LayerInfo>,
    pub overlay_markers: usize,
    /// Source layout format: `"gds"`, `"oasis"`, or `"def"` (v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Unique cell definitions retained in the non-flattened hierarchy (v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_count: Option<u64>,
    /// Total hierarchical placement references (`SREF`/`AREF`/`PLACEMENT`) across cells (v0.9.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayerInfo {
    pub gds_layer: u16,
    pub gds_datatype: u16,
    /// Color used in rendered frames, as `#rrggbb`.
    pub color_hex: String,
    /// Human-readable PDK layer name (e.g. "met1", "li1", "poly", "prBoundary", "Cells").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Layer category for quick UI presets: "routing", "via", "device", "cells", "boundary", "other".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// What is close to a point of a layout.
pub(crate) struct Nearby {
    pub(crate) cells: Vec<NearbyCell>,
    pub(crate) shapes: Vec<NearbyShape>,
}

pub(crate) struct NearbyCell {
    pub(crate) name: String,
    pub(crate) bounds_um: Bounds,
    /// As in DEF. None for angles that it does not have.
    pub(crate) orientation: Option<&'static str>,
    pub(crate) distance_um: f64,
}

pub(crate) struct NearbyShape {
    pub(crate) layer: (u16, u16),
    pub(crate) name: String,
    pub(crate) category: Option<Category>,
    pub(crate) bounds_um: Bounds,
    pub(crate) distance_um: f64,
}

/// Scenes are extracted for steps of zoom and position instead of the exact viewport. That makes
/// them reusable for most frames of a pan or zoom gesture.
#[derive(Debug, Clone, PartialEq)]
struct SceneKey {
    /// Pixel size in micrometers, as a power of two per axis.
    zoom: [i32; 2],
    /// First and last tile per axis.
    tiles: [i64; 4],
    visible_layers: Vec<(u16, u16)>,
}

impl SceneKey {
    fn new(req: &ViewportRequest) -> Self {
        let [x0, y0, x1, y1] = req.world_bounds_um;
        let zoom = [
            (x1 - x0) / f64::from(req.width_px),
            (y1 - y0) / f64::from(req.height_px),
        ]
        .map(|pixel| pixel.log2().floor() as i32);
        let tile = zoom.map(|z| f64::from(z).exp2() * TILE_PX);
        let mut visible_layers = req.visible_layers.clone();
        visible_layers.sort_unstable();
        visible_layers.dedup();
        Self {
            zoom,
            tiles: [
                (x0 / tile[0]).floor() as i64,
                (y0 / tile[1]).floor() as i64,
                (x1 / tile[0]).ceil() as i64,
                (y1 / tile[1]).ceil() as i64,
            ],
            visible_layers,
        }
    }

    /// Lower bound of the pixel size, more than half of the real one.
    fn pixel_um(&self) -> [f64; 2] {
        self.zoom.map(|z| f64::from(z).exp2())
    }

    fn region_um(&self) -> Bounds {
        let [px, py] = self.pixel_um().map(|p| p * TILE_PX);
        let [x0, y0, x1, y1] = self.tiles.map(|t| t as f64);
        [x0 * px, y0 * py, x1 * px, y1 * py]
    }
}

impl LayoutDocument {
    /// Reads a GDSII file, or an OASIS file or a DEF if that is its extension, and the markers stored next
    /// to it.
    pub fn open(id: impl Into<String>, path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                CoreError::NotFound(format!("layout '{}'", path.display()))
            }
            _ => e.into(),
        })?;
        let mut input = BufReader::with_capacity(1 << 20, file);
        let format = Format::of(path).unwrap_or(Format::Gds);
        let read = |input: &mut dyn Read| match format {
            Format::Oasis => oasis::read(input),
            _ => gds::read(input),
        };
        let library = match format {
            Format::Def => def::read(input, TechSizes::find(path)?)?,
            _ if compressed::is_compressed(&mut input)? => compressed::read(input, read)?,
            _ => read(&mut input)?,
        };
        let overlays = overlay::read_markers(path)?;
        Self::new(id.into(), library, format, overlays, Some(path))
    }

    /// Parses GDSII data in memory.
    pub fn from_gds(id: impl Into<String>, data: &[u8]) -> Result<Self> {
        Self::new(id.into(), gds::read(data)?, Format::Gds, vec![], None)
    }

    /// Parses OASIS data in memory.
    pub fn from_oas(id: impl Into<String>, data: &[u8]) -> Result<Self> {
        Self::new(id.into(), oasis::read(data)?, Format::Oasis, vec![], None)
    }

    fn new(
        id: String,
        mut library: Library,
        format: Format,
        overlays: Vec<OverlayMarker>,
        path: Option<&Path>,
    ) -> Result<Self> {
        let mut layer_names = std::mem::take(&mut library.layer_names);
        let hierarchy = Hierarchy::build(library, paint_order)?;
        let pdk = Pdk::detect(path, &hierarchy.layers);
        // KLayout writes `met1.drawing`. The layers are called as in the GDSII file of the same layout.
        if let (Format::Oasis, Some(pdk)) = (format, pdk) {
            layer_names.retain(|number, _| pdk.describe(*number).is_none());
        }
        let bounds = hierarchy.bounds();
        Ok(Self {
            id,
            top_cell: hierarchy.top_name().into(),
            bounds_um: if bounds == EMPTY {
                [0.0; 4]
            } else {
                bounds.map(|v| v * hierarchy.um_per_dbu)
            },
            overlays,
            pdk,
            layer_names,
            format,
            hierarchy,
            scenes: Mutex::default(),
            scenes_3d: GeometryCache::default(),
            stack: OnceLock::new(),
        })
    }

    pub(crate) fn names(&self) -> LayerNames<'_> {
        LayerNames {
            pdk: self.pdk,
            own: Some(&self.layer_names),
        }
    }

    /// The layers with their heights, see [`LayoutDocument::stack_info`].
    pub(crate) fn stack(&self) -> &LayoutStackInfo {
        self.stack.get_or_init(|| self.resolve_stack())
    }

    /// Whether it was made from a DEF, which has the outlines of cells instead of their contents.
    pub fn is_def(&self) -> bool {
        self.format == Format::Def
    }

    /// Cells at any depth and shapes that are no further from a point than `radius_um`.
    pub(crate) fn nearby(
        &self,
        at_um: [f64; 2],
        radius_um: f64,
        is_visible: impl Fn((u16, u16)) -> bool,
    ) -> Nearby {
        let um = self.hierarchy.um_per_dbu;
        let layers = &self.hierarchy.layers;
        let visible: Vec<bool> = layers.iter().map(|layer| is_visible(*layer)).collect();
        let at = at_um.map(|v| v / um);
        let (cells, shapes) = self.hierarchy.hits(at, radius_um / um, &visible);
        let names = self.names();
        let cells = cells.into_iter().map(|hit| NearbyCell {
            name: self.hierarchy.cell_name(hit.what.0).into(),
            bounds_um: hit.bounds.map(|v| v * um),
            orientation: def::orientation_name(hit.what.1),
            distance_um: hit.distance * um,
        });
        let shapes = shapes.into_iter().map(|hit| {
            let layer = layers[usize::from(hit.what)];
            let described = names.describe(layer);
            let number = || format!("{}/{}", layer.0, layer.1);
            NearbyShape {
                layer,
                category: described.as_ref().map(|(_, category)| *category),
                name: described.map_or_else(number, |(name, _)| name),
                bounds_um: hit.bounds.map(|v| v * um),
                distance_um: hit.distance * um,
            }
        });
        Nearby {
            cells: cells.collect(),
            shapes: shapes.collect(),
        }
    }

    pub fn info(&self) -> LayoutInfo {
        let names = self.names();
        let layers = self.hierarchy.used_layers().map(|(layer, datatype)| {
            let c = default_layer_color((layer, datatype));
            let (name, category) = names.describe((layer, datatype)).unzip();
            LayerInfo {
                gds_layer: layer,
                gds_datatype: datatype,
                color_hex: format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b),
                name,
                category: category.map(|c| c.as_str().into()),
            }
        });
        LayoutInfo {
            document_id: self.id.clone(),
            top_cell: self.top_cell.clone(),
            bounds_um: self.bounds_um,
            layers: layers.collect(),
            overlay_markers: self.overlays.len(),
            format: Some(self.format.as_str().into()),
            cell_count: Some(self.hierarchy.cell_count()),
            instance_count: Some(self.hierarchy.instance_count()),
        }
    }

    /// Generates a lightweight synthetic chip layout (macros, power rails, metal routing)
    /// for end-to-end renderer & UI testing without requiring an external GDSII file.
    pub fn synthetic_demo() -> Self {
        let mut top = RawCell {
            name: "picorv32_demo".into(),
            ..RawCell::default()
        };
        let mut add = |layer: (u16, u16), bounds: [f64; 4]| {
            let rect: DbuRect = bounds.map(|v| (v * 1000.0).round() as i32);
            top.shapes.entry(layer).or_default().push(rect);
        };
        // Die boundary
        add((235, 4), [0.0, 0.0, 200.0, 200.0]);
        // Two SRAM macro blocks
        add((68, 20), [15.0, 120.0, 85.0, 185.0]);
        add((68, 20), [115.0, 120.0, 185.0, 185.0]);
        // Standard-cell rows (metal1) & metal2/metal3 routing stripes
        for row in 0..16 {
            let y = 12.0 + f64::from(row) * 6.0;
            for col in 0..24 {
                let x = 12.0 + f64::from(col) * 7.4;
                add((68, 20), [x, y, x + 5.8, y + 4.2]);
            }
        }
        for i in 0..20 {
            let x = 10.0 + f64::from(i) * 9.5;
            add((69, 20), [x, 8.0, x + 1.2, 192.0]);
        }
        for i in 0..14 {
            let y = 14.0 + f64::from(i) * 13.0;
            add((70, 20), [8.0, y, 192.0, y + 1.6]);
        }
        let library = Library {
            um_per_dbu: 0.001,
            cells: vec![top],
            layer_names: BTreeMap::new(),
        };
        Self::new(DEMO_DOCUMENT_ID.into(), library, Format::Gds, vec![], None)
            .expect("the demo layout is valid")
    }

    /// Culls and simplifies the geometry for the requested viewport, and projects the markers.
    /// Fails for viewports that cannot be rendered.
    pub fn extract_scene(&self, req: &ViewportRequest) -> Result<ViewportScene> {
        validate_viewport(req)?;
        let size_px = [req.width_px, req.height_px];
        let geometry = self.geometry(SceneKey::new(req));
        let overlays = if req.show_overlays {
            let transform = ScreenTransform::new(req.world_bounds_um, size_px);
            overlay::project(&self.overlays, &transform, size_px)
        } else {
            vec![]
        };
        let total = self.hierarchy.flat_shapes();
        Ok(ViewportScene {
            width_px: req.width_px,
            height_px: req.height_px,
            world_bounds_um: req.world_bounds_um,
            culled_count: (total - geometry.rects.len() as f64).max(0.0) as usize,
            geometry,
            overlay_rects: overlay::quads(&overlays, size_px),
            overlays,
        })
    }

    fn geometry(&self, key: SceneKey) -> Arc<SceneGeometry> {
        let lock = || self.scenes.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut scenes = lock();
            if let Some(i) = scenes.iter().position(|(k, _)| *k == key) {
                // Keep the scenes in the order of their last use.
                let entry = scenes.remove(i).expect("position is valid");
                let geometry = Arc::clone(&entry.1);
                scenes.push_back(entry);
                return geometry;
            }
        }
        let geometry = Arc::new(self.extract_geometry(&key));
        let mut scenes = lock();
        if scenes.len() == CACHED_SCENES {
            scenes.pop_front();
        }
        scenes.push_back((key, Arc::clone(&geometry)));
        geometry
    }

    fn extract_geometry(&self, key: &SceneKey) -> SceneGeometry {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let um = self.hierarchy.um_per_dbu;
        let region = key.region_um();
        let all = key.visible_layers.is_empty();
        let layers = &self.hierarchy.layers;
        let visible: Vec<bool> = layers
            .iter()
            .map(|l| all || key.visible_layers.binary_search(l).is_ok())
            .collect();
        let mut query = Query {
            view: region.map(|v| v / um),
            detail: key.pixel_um().map(|p| p * PIXELS_PER_DETAIL / um),
            visible: &visible,
            max_shapes: MAX_SCENE_RECTS,
        };
        let shapes = loop {
            match self.hierarchy.extract(&query) {
                Some(shapes) => break shapes,
                // Ends at the latest when the whole design is a single box per layer.
                None => query.detail = query.detail.map(|d| d * 2.0),
            }
        };

        let origin = [region[0], region[1]];
        let mut rects = Vec::with_capacity(shapes.iter().map(Vec::len).sum());
        for (&layer, shapes) in layers.iter().zip(&shapes) {
            let c = default_layer_color(layer);
            rects.extend(shapes.iter().filter_map(|(b, coverage)| {
                let alpha = (f32::from(c.a) * coverage).round() as u8;
                let bounds = [0, 1, 2, 3].map(|i| (b[i] * um - origin[i % 2]) as f32);
                (alpha > 0).then_some(SceneRect {
                    bounds,
                    color: [c.r, c.g, c.b, alpha],
                })
            }));
        }
        SceneGeometry {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            document_id: self.id.clone(),
            origin_um: origin,
            rects,
        }
    }
}

#[cfg(test)]
mod tests;

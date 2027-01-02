//! Where the layers of a chip are above the silicon, for drawing it in three dimensions.
//!
//! GDSII and DEF only have positions in the plane. Heights and thicknesses come from tables of the
//! supported processes, and for all other technologies from a stack that is merely plausible.

use openhighway_core::{LayerMaterial3d, LayoutStackInfo, StackLayer3d};

use crate::color::{RgbaColor, default_layer_color};
use crate::def;
use crate::document::LayoutDocument;
use crate::geometry::without_noise;
use crate::pdk::{Category, Number, Pdk};

mod processes;

use LayerMaterial3d::{
    Boundary, Contact, Diffusion, Metal, Mim, Other, Passivation, Poly, Substrate, Via, Well,
};
use processes::Process;

/// Bottom of the silicon that is drawn below the layers. Its surface is at zero.
pub(crate) const SUBSTRATE_BOTTOM_UM: f64 = -0.35;
/// Flatter stacks would look like a picture of two dimensions.
const MIN_HEIGHT_UM: f64 = 1.0;
/// Outlines and markers lie on the silicon, because there is no material behind them.
const FLAT: [f64; 2] = [0.0, 0.01];

/// Blocks that stand for the cells of a DEF.
const CELLS: [f64; 2] = [0.05, 0.85];
const MACROS: [f64; 2] = [0.05, 1.35];
/// Lower, so that the cells that do something stand out.
const FILLERS: [f64; 2] = [0.05, 0.45];
/// Lowest metal above which these fit.
const ABOVE_MACROS_UM: f64 = 1.38;

/// Layers below this opacity are drawn so that one can see through them.
const MIN_SOLID_OPACITY: f32 = 0.5;
const MARKER_OPACITY: f32 = 0.1;

/// Datatypes whose shapes tell something about a layer, without being a part of it.
const ANNOTATIONS: [&str; 12] = [
    "label", "blockage", "res", "cut", "short", "net", "probe", "boundary", "block", "nofill",
    "slit", "text",
];

/// How the boxes of a layer are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bucket {
    Via,
    Solid,
    Translucent,
}

impl Bucket {
    pub(crate) fn of(layer: &StackLayer3d) -> Self {
        match layer.material {
            Contact | Via => Self::Via,
            _ if layer.opacity < MIN_SOLID_OPACITY => Self::Translucent,
            _ => Self::Solid,
        }
    }
}

/// Height, material and opacity of a layer.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    z: [f64; 2],
    material: LayerMaterial3d,
    opacity: f32,
    connects: Option<[String; 2]>,
}

impl Place {
    fn new(z: [f64; 2], material: LayerMaterial3d) -> Self {
        let opacity = match material {
            Contact | Via | Substrate => 1.0,
            Metal | Mim | Poly | Diffusion | Other => 0.92,
            Well => 0.35,
            Passivation => 0.3,
            Boundary => 0.25,
        };
        Self {
            z,
            material,
            opacity,
            connects: None,
        }
    }

    fn outline() -> Self {
        Self::new(FLAT, Boundary)
    }

    /// For layers that only mark an area.
    fn marker() -> Self {
        Self {
            opacity: MARKER_OPACITY,
            ..Self::new(FLAT, Other)
        }
    }
}

/// A layer of a document, before its place is known.
struct Layer {
    number: Number,
    name: String,
    /// None if nothing is known about it.
    category: Option<Category>,
}

/// The blocks for the cells of a DEF. They stay below the metals at `first_metal_um`.
fn block(number: Number, first_metal_um: f64) -> Option<Place> {
    let z = match number {
        def::CELLS => CELLS,
        def::MACROS => MACROS,
        def::FILLERS => FILLERS,
        _ => return None,
    };
    let fits = z[1] < first_metal_um;
    let scale = if fits {
        1.0
    } else {
        first_metal_um / ABOVE_MACROS_UM
    };
    Some(Place::new(z.map(|v| v * scale), Other))
}

/// The place of a layer in a known process.
fn place_in(process: &Process, pdk: &Pdk, layer: &Layer) -> Place {
    if let Some(block) = block(layer.number, process.first_metal_um()) {
        return block;
    }
    if layer.number == def::PINS {
        return Place::new(process.pins_um(), Metal);
    }
    if layer.category == Some(Category::Boundary) {
        return Place::outline();
    }
    let Some((name, purpose)) = pdk.role(layer.number) else {
        return match layer.category {
            // Above everything else, where it hides nothing that is known.
            Some(Category::Routing) => Place::new(process.above_um(), Metal),
            Some(Category::Via) => Place::new(process.above_um(), Via),
            _ => Place::marker(),
        };
    };
    if purpose.is_some_and(|purpose| ANNOTATIONS.contains(&purpose)) {
        return Place::marker();
    }
    process.level(name).map_or_else(Place::marker, |level| {
        let mut place = Place::new(level.z, level.material);
        place.connects = level.connects.map(|names| names.map(String::from));
        place
    })
}

/// Thickness of the levels of an unknown technology.
const DEVICE_UM: f64 = 0.2;
const ROUTING_UM: f64 = 0.35;
const VIA_UM: f64 = 0.4;
const GAP_UM: f64 = 0.05;

/// The material of a layer that is neither a wire nor a via, by what it is called in most technologies.
fn material_of(name: &str) -> LayerMaterial3d {
    let name = name.to_ascii_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    if has(&["well"]) {
        Well
    } else if has(&["diff", "activ", "oxide"]) || name == "od" {
        Diffusion
    } else if has(&["poly", "gate"]) {
        Poly
    } else {
        Other
    }
}

/// Wires and vias from the bottom to the top, as indices. In most technologies, the numbers follow the
/// stack. Some have one range of numbers for metals and another one for vias.
fn interleaved(layers: &[Layer]) -> Vec<usize> {
    let of = |category: Category| {
        let found = (0..layers.len()).filter(|i| layers[*i].category == Some(category));
        // Pins are on any of the metals.
        let mut found: Vec<usize> = found.filter(|i| layers[*i].number != def::PINS).collect();
        found.sort_by_key(|i| layers[*i].number);
        found
    };
    let (wires, vias) = (of(Category::Routing), of(Category::Via));
    let number = |i: Option<&usize>| i.map(|i| layers[*i].number);
    let are_apart =
        number(wires.last()) < number(vias.first()) || number(vias.last()) < number(wires.first());
    let mut order: Vec<usize> = Vec::with_capacity(layers.len());
    if are_apart && wires.len() > 1 && vias.len() > 1 {
        // With as many vias as metals, the first ones are the contacts.
        let (first, second) = match vias.len() >= wires.len() {
            true => (&vias, &wires),
            false => (&wires, &vias),
        };
        for i in 0..first.len().max(second.len()) {
            order.extend(first.get(i).into_iter().chain(second.get(i)));
        }
    } else {
        order.extend(wires.iter().chain(&vias));
        order.sort_by_key(|i| layers[*i].number);
    }
    order.extend((0..layers.len()).filter(|i| layers[*i].number == def::PINS));
    order
}

/// Places for the layers of an unknown technology.
fn inferred(layers: &[Layer]) -> Vec<Place> {
    let mut places: Vec<Place> = layers.iter().map(|_| Place::outline()).collect();
    let has_cells = layers.iter().any(|layer| layer.number.0 == def::CORE.0);
    let mut devices = Vec::new();
    for (i, layer) in layers.iter().enumerate() {
        match layer.category {
            Some(Category::Cells) => {
                if let Some(block) = block(layer.number, ABOVE_MACROS_UM) {
                    places[i] = block;
                }
            }
            Some(Category::Device | Category::Other) | None => devices.push(i),
            Some(Category::Boundary | Category::Routing | Category::Via) => {}
        }
    }
    let rank = |i: &usize| match material_of(&layers[*i].name) {
        Well => 0,
        Diffusion => 1,
        Poly => 2,
        _ => 3,
    };
    devices.sort_by_key(|i| (rank(i), layers[*i].number));
    let mut top = GAP_UM;
    for i in &devices {
        let z = [top, top + DEVICE_UM];
        places[*i] = Place::new(z, material_of(&layers[*i].name));
        top = z[1] + GAP_UM;
    }
    if has_cells {
        // The same in all stages of a flow, whether there are macros or not.
        top = top.max(ABOVE_MACROS_UM);
    }
    let order = interleaved(layers);
    let is_wire = |i: usize| layers[i].category == Some(Category::Routing);
    for (position, &i) in order.iter().enumerate() {
        let name = layers[i].name.to_ascii_lowercase();
        let (material, thickness) = match is_wire(i) {
            true => (Metal, ROUTING_UM),
            false if name.contains("cont") || name.starts_with("ct") => (Contact, VIA_UM),
            false => (Via, VIA_UM),
        };
        places[i] = Place::new([top, top + thickness], material);
        top += thickness;
        if material != Metal {
            let below = order[..position].iter().rev().find(|i| is_wire(**i));
            let below = below.or(devices.last());
            let above = order[position..].iter().find(|i| is_wire(**i));
            let names = below.zip(above);
            places[i].connects = names.map(|(a, b)| [a, b].map(|i| layers[*i].name.clone()));
        }
    }
    places
}

/// Cuts are as small as the wires around them, and in some processes they have the same number. In this
/// color one can tell them apart.
fn display_color(number: Number, material: LayerMaterial3d) -> RgbaColor {
    let mut color = default_layer_color(number);
    if matches!(material, Contact | Via) {
        let toward = |c: u8, metal: u8| ((u16::from(c) * 11 + u16::from(metal) * 9) / 20) as u8;
        color.r = toward(color.r, 236);
        color.g = toward(color.g, 232);
        color.b = toward(color.b, 220);
    }
    color
}

impl LayoutDocument {
    /// Every layer that is used, from the bottom to the top, with its height above the silicon.
    pub fn stack_info(&self) -> LayoutStackInfo {
        self.stack().clone()
    }

    pub(crate) fn resolve_stack(&self) -> LayoutStackInfo {
        let names = self.names();
        let layers: Vec<Layer> = self
            .hierarchy
            .used_layers()
            .map(|number| {
                let (name, category) = names.describe(number).unzip();
                Layer {
                    number,
                    name: name.unwrap_or_else(|| format!("{}/{}", number.0, number.1)),
                    category,
                }
            })
            .collect();
        let known = names.pdk.and_then(|pdk| Some((pdk, Process::of(pdk)?)));
        let places = match known {
            Some((pdk, process)) => layers
                .iter()
                .map(|layer| place_in(process, pdk, layer))
                .collect(),
            None => inferred(&layers),
        };
        let mut placed: Vec<(Layer, Place)> = layers.into_iter().zip(places).collect();
        // At the same height, the layer itself comes before its pins and fill, which have longer names.
        placed.sort_by(|(a, x), (b, y)| {
            (x.z[0].total_cmp(&y.z[0]))
                .then(x.z[1].total_cmp(&y.z[1]))
                .then_with(|| a.name.contains('.').cmp(&b.name.contains('.')))
                .then_with(|| a.number.cmp(&b.number))
        });
        let height = placed.iter().map(|(_, place)| place.z[1]);
        LayoutStackInfo {
            document_id: self.id.clone(),
            pdk: known.map(|(pdk, _)| pdk.id.into()),
            stack_source: match known {
                Some(_) => "pdk_builtin".into(),
                None => "generic_inferred".into(),
            },
            total_height_um: height.fold(MIN_HEIGHT_UM, f64::max),
            layers: placed
                .into_iter()
                .zip(0..)
                .map(|((layer, place), stack_order)| {
                    let c = display_color(layer.number, place.material);
                    let [bottom, top] = place.z;
                    StackLayer3d {
                        gds_layer: layer.number.0,
                        gds_datatype: layer.number.1,
                        name: layer.name,
                        category: layer.category.unwrap_or(Category::Other).as_str().into(),
                        material: place.material,
                        z_min_um: bottom,
                        z_max_um: top,
                        thickness_um: without_noise(top - bottom),
                        color_hex: format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b),
                        opacity: place.opacity,
                        stack_order,
                        connects_layers: place.connects,
                    }
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests;

use super::*;
use crate::gds::tests::Writer;
use crate::pdk;

/// A layout with a square on each of some layers.
fn document(numbers: &[Number]) -> LayoutDocument {
    let mut w = Writer::new();
    w.cell("TOP", |w| {
        for number in numbers {
            w.rect_on(*number, [0, 0, 1000, 1000]);
        }
    });
    LayoutDocument::from_gds("test", w.finish()).unwrap()
}

fn def(name: &str, text: &str, cells: &str) -> LayoutDocument {
    let dir = format!("openhighway-stack-{name}-{}", std::process::id());
    let dir = std::env::temp_dir().join(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("3_place.def");
    std::fs::write(&path, text).unwrap();
    std::fs::write(dir.join("3_place.def.cells"), cells).unwrap();
    let document = LayoutDocument::open("3_place.def", &path);
    std::fs::remove_dir_all(&dir).unwrap();
    document.unwrap()
}

fn named<'a>(stack: &'a LayoutStackInfo, name: &str) -> &'a StackLayer3d {
    let layer = stack.layers.iter().find(|layer| layer.name == name);
    layer.unwrap_or_else(|| panic!("no layer '{name}'"))
}

fn z(stack: &LayoutStackInfo, name: &str) -> [f64; 2] {
    let layer = named(stack, name);
    [layer.z_min_um, layer.z_max_um]
}

/// What has to be true for every stack.
fn check(stack: &LayoutStackInfo) {
    assert!(stack.total_height_um >= 1.0);
    for (layer, order) in stack.layers.iter().zip(0..) {
        let name = &layer.name;
        assert_eq!(layer.stack_order, order, "{name}");
        assert!(
            0.0 <= layer.z_min_um && layer.z_min_um < layer.z_max_um,
            "{name}"
        );
        assert!(layer.z_max_um <= stack.total_height_um, "{name}");
        let thickness = layer.z_max_um - layer.z_min_um;
        assert!((layer.thickness_um - thickness).abs() < 1e-9, "{name}");
        let expected = match layer.material {
            Boundary | Well => 0.25..=0.4,
            Metal => 0.92..=0.92,
            Via | Contact => 1.0..=1.0,
            _ => 0.0..=1.0,
        };
        assert!(
            expected.contains(&layer.opacity),
            "{name}: {}",
            layer.opacity
        );
        assert!(layer.color_hex.len() == 7 && layer.color_hex.starts_with('#'));
        let Some([below, above]) = &layer.connects_layers else {
            continue;
        };
        // A via fills the gap between its two metals.
        assert!(matches!(layer.material, Via | Contact), "{name}");
        let find = |name: &String| stack.layers.iter().find(|layer| layer.name == *name);
        if let Some(above) = find(above) {
            assert!((above.z_min_um - layer.z_max_um).abs() < 1e-9, "{name}");
        }
        if let Some(below) = find(below).filter(|below| below.material == Metal) {
            assert!((below.z_max_um - layer.z_min_um).abs() < 1e-9, "{name}");
        }
    }
    let bottoms = || stack.layers.iter().map(|layer| layer.z_min_um);
    assert!(bottoms().zip(bottoms().skip(1)).all(|(a, b)| a <= b));
}

#[test]
fn all_five_processes_have_a_height_for_each_of_their_layers() {
    for pdk in pdk::ALL {
        let process = Process::of(pdk).expect(pdk.id);
        for level in process.levels() {
            let name = level.name();
            assert!(
                pdk.number(name).is_some(),
                "{} has no layer '{name}'",
                pdk.id
            );
            for end in level.connects.iter().flatten() {
                assert!(
                    process.level(end).is_some(),
                    "{}: {name} on '{end}'",
                    pdk.id
                );
            }
        }
        for (name, number, category) in pdk.layers() {
            let needs_height = matches!(category, Category::Routing | Category::Via);
            let (main, _) = pdk.role(*number).unwrap();
            let is_known = process.level(main).is_some();
            assert!(!needs_height || is_known, "{}: '{name}'", pdk.id);
        }

        let numbers: Vec<Number> = pdk.layers().iter().map(|(_, number, _)| *number).collect();
        let document = document(&numbers);
        let stack = document.stack_info();
        assert_eq!(stack.document_id, "test");
        assert_eq!(stack.pdk.as_deref(), Some(pdk.id));
        assert_eq!(stack.stack_source, "pdk_builtin");
        assert_eq!(stack.layers.len(), numbers.len());
        check(&stack);
    }
}

#[test]
fn sky130_has_its_published_heights() {
    let numbers = [
        (64, 20),
        (65, 20),
        (66, 20),
        (66, 44),
        (67, 20),
        (67, 44),
        (68, 20),
        (68, 44),
    ];
    let more = [
        (69, 20),
        (69, 44),
        (70, 20),
        (70, 44),
        (71, 20),
        (71, 44),
        (72, 20),
        (235, 4),
    ];
    let stack = document(&[&numbers[..], &more].concat()).stack_info();
    check(&stack);
    assert_eq!(stack.total_height_um, 6.65);
    let names: Vec<&str> = stack.layers.iter().map(|layer| &layer.name[..]).collect();
    let expected = [
        "prBoundary",
        "nwell",
        "diff",
        "poly",
        "licon1",
        "li1",
        "mcon",
        "met1",
        "via",
        "met2",
        "via2",
        "met3",
        "via3",
        "met4",
        "via4",
        "met5",
    ];
    assert_eq!(names, expected);
    assert_eq!(z(&stack, "licon1"), [0.32, 0.94]);
    assert_eq!(z(&stack, "met1"), [1.38, 1.74]);
    assert_eq!(z(&stack, "via4"), [4.88, 5.39]);
    assert_eq!(z(&stack, "met5"), [5.39, 6.65]);
    assert_eq!(named(&stack, "met5").thickness_um, 1.26);
    let ends = |name| named(&stack, name).connects_layers.clone().unwrap();
    assert_eq!(ends("licon1"), ["poly", "li1"]);
    assert_eq!(ends("mcon"), ["li1", "met1"]);
    assert_eq!(ends("via3"), ["met3", "met4"]);
    assert_eq!(named(&stack, "licon1").material, Contact);
    assert_eq!(named(&stack, "via3").material, Via);
    assert_eq!(named(&stack, "nwell").material, Well);
}

#[test]
fn the_thick_metals_of_ihp_are_on_top() {
    let numbers: Vec<Number> = pdk::IHP_SG13G2
        .layers()
        .iter()
        .map(|(_, n, _)| *n)
        .collect();
    let stack = document(&numbers).stack_info();
    assert_eq!(z(&stack, "TopMetal1"), [6.54, 8.54]);
    assert_eq!(z(&stack, "TopMetal2"), [11.34, 14.34]);
    assert_eq!(z(&stack, "TopVia1"), [5.69, 6.54]);
    assert_eq!(named(&stack, "TopMetal2").thickness_um, 3.0);
    let ends = named(&stack, "TopVia2").connects_layers.clone();
    assert_eq!(ends.unwrap(), ["TopMetal1", "TopMetal2"]);
    assert_eq!(named(&stack, "MIM").material, Mim);
}

#[test]
fn metals_get_thicker_toward_the_top() {
    for (pdk, metals, lowest, highest) in [
        (
            &pdk::ASAP7,
            ["M1", "M3", "M5", "M7", "M8", "M9"],
            0.036,
            0.5,
        ),
        (
            &pdk::NANGATE45,
            ["metal1", "metal3", "metal5", "metal7", "metal8", "metal10"],
            0.13,
            2.0,
        ),
        (
            &pdk::GF180MCU,
            ["Metal1", "Metal2", "Metal3", "Metal4", "Metal5", "MetalTop"],
            0.54,
            0.99,
        ),
    ] {
        let numbers: Vec<Number> = pdk.layers().iter().map(|(_, number, _)| *number).collect();
        let stack = document(&numbers).stack_info();
        let thickness = metals.map(|name| named(&stack, name).thickness_um);
        assert!(thickness.is_sorted(), "{thickness:?}");
        assert!((thickness[0] - lowest).abs() < 1e-9, "{}", pdk.id);
        assert!((thickness[5] - highest).abs() < 1e-9, "{}", pdk.id);
    }
}

#[test]
fn pins_and_labels_of_a_metal_are_not_metal_everywhere() {
    // met1, its pins, its labels and its blockages.
    let stack = document(&[(68, 20), (68, 16), (68, 5), (68, 10), (69, 20), (70, 20)]).stack_info();
    check(&stack);
    let of = |number: Number| {
        let mut layers = stack.layers.iter();
        layers
            .find(|l| (l.gds_layer, l.gds_datatype) == number)
            .unwrap()
    };
    assert_eq!(of((68, 16)).material, Metal);
    assert_eq!(of((68, 16)).z_min_um, 1.38);
    assert!(of((68, 20)).stack_order < of((68, 16)).stack_order);
    for annotation in [(68, 5), (68, 10)] {
        assert_eq!(of(annotation).material, Other, "{annotation:?}");
        assert!(of(annotation).z_max_um <= 0.011);
        assert_eq!(Bucket::of(of(annotation)), Bucket::Translucent);
    }
}

#[test]
fn an_unknown_technology_gets_a_plausible_stack() {
    // Ordered by number, whatever the order in the file is.
    let numbers = [(213, 7), (200, 7), (212, 7), (201, 7), (211, 7)];
    let stack = document(&numbers).stack_info();
    assert_eq!(stack.pdk, None);
    assert_eq!(stack.stack_source, "generic_inferred");
    check(&stack);
    let order: Vec<u16> = stack.layers.iter().map(|layer| layer.gds_layer).collect();
    assert_eq!(order, [200, 201, 211, 212, 213]);
    // None of them overlap.
    let layers = || stack.layers.iter();
    assert!(
        layers()
            .zip(layers().skip(1))
            .all(|(a, b)| a.z_max_um < b.z_min_um)
    );
    assert_eq!(document(&numbers).stack_info(), stack);

    let empty = document(&[]).stack_info();
    assert!(empty.layers.is_empty());
    assert_eq!(empty.total_height_um, 1.0);
}

fn layer(number: u16, name: &str, category: Category) -> Layer {
    Layer {
        number: (number, 0),
        name: name.into(),
        category: Some(category),
    }
}

/// Names from the bottom to the top.
fn order_of(layers: &[Layer]) -> Vec<&str> {
    let order = interleaved(layers);
    order.iter().map(|i| &layers[*i].name[..]).collect()
}

#[test]
fn wires_and_vias_take_turns() {
    use Category::{Device, Routing, Via as Cut};
    let by_number = [
        layer(5, "M2", Routing),
        layer(2, "CONT", Cut),
        layer(3, "M1", Routing),
        layer(4, "VIA1", Cut),
        layer(1, "POLY", Device),
    ];
    assert_eq!(order_of(&by_number), ["CONT", "M1", "VIA1", "M2"]);
    let places = inferred(&by_number);
    let connects = |i: usize| places[i].connects.clone().unwrap();
    assert_eq!(connects(1), ["POLY", "M1"]);
    assert_eq!(connects(3), ["M1", "M2"]);
    assert_eq!(places[1].material, Contact);
    assert_eq!(places[3].material, Via);
    assert_eq!(places[4].material, Poly);
    assert!(places[4].z[1] <= places[1].z[0]);
    assert!(places[1].z[1] == places[2].z[0] && places[3].z[1] == places[0].z[0]);

    // Metals have numbers from 31 on, and vias from 51 on.
    let by_rank = [
        layer(31, "M1", Routing),
        layer(32, "M2", Routing),
        layer(33, "M3", Routing),
        layer(51, "VIA1", Cut),
        layer(52, "VIA2", Cut),
    ];
    assert_eq!(order_of(&by_rank), ["M1", "VIA1", "M2", "VIA2", "M3"]);
}

/// Cells, a filler, a macro and a wire.
const PLACED: &str = "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 30000 30000 ) ;\n\
    ROW R0 unithd 0 1000 N DO 60 BY 1 STEP 460 0 ;\nROW R1 unithd 0 2000 FS DO 60 BY 1 STEP 460 0 ;\n\
    COMPONENTS 3 ;\n- u1 inv + PLACED ( 1000 1000 ) N ;\n- f1 fill + SOURCE DIST + PLACED ( 3000 1000 ) N ;\n\
    - ram sram + FIXED ( 10000 10000 ) N ;\nEND COMPONENTS\n\
    SPECIALNETS 1 ;\n- VDD ( * VDD )\n + ROUTED {metal} 400 + SHAPE STRIPE ( 0 500 ) ( 9000 * )\n ;\n\
    END SPECIALNETS\nEND DESIGN\n";
const SIZES: &str = "MACRO inv\n  SIZE 2 BY 1 ;\nEND inv\nMACRO fill\n  SIZE 2 BY 1 ;\nEND fill\n\
    MACRO sram\n  SIZE 15 BY 10 ;\nEND sram\n";

#[test]
fn a_def_without_a_known_process_shows_its_cells_as_blocks() {
    let document = def("generic", &PLACED.replace("{metal}", "MET3"), SIZES);
    let stack = document.stack_info();
    assert_eq!(stack.stack_source, "generic_inferred");
    check(&stack);
    let of = |number: Number| {
        let mut layers = stack.layers.iter();
        let layer = layers.find(|l| (l.gds_layer, l.gds_datatype) == number);
        let layer = layer.unwrap();
        (
            [layer.z_min_um, layer.z_max_um],
            layer.material,
            Bucket::of(layer),
        )
    };
    assert_eq!(of(def::CELLS), ([0.05, 0.85], Other, Bucket::Solid));
    assert_eq!(of(def::MACROS), ([0.05, 1.35], Other, Bucket::Solid));
    assert_eq!(of(def::FILLERS), ([0.05, 0.45], Other, Bucket::Solid));
    assert_eq!(of(def::DIE), ([0.0, 0.01], Boundary, Bucket::Translucent));
    // The wire does not go through the macro.
    assert!(named(&stack, "MET3").z_min_um >= 1.35);
}

#[test]
fn the_cells_of_a_def_stay_below_the_first_metal_of_its_process() {
    let document = def("sky130", &PLACED.replace("{metal}", "met1"), SIZES);
    let stack = document.stack_info();
    assert_eq!(stack.pdk.as_deref(), Some("sky130"));
    let of = |number: Number| {
        let mut layers = stack.layers.iter();
        let layer = layers.find(|l| (l.gds_layer, l.gds_datatype) == number);
        layer.map(|layer| [layer.z_min_um, layer.z_max_um]).unwrap()
    };
    assert_eq!(of(def::CELLS), [0.05, 0.85]);
    assert_eq!(of(def::MACROS), [0.05, 1.35]);
    assert_eq!(z(&stack, "met1"), [1.38, 1.74]);

    for pdk in pdk::ALL {
        let first = Process::of(pdk).unwrap().first_metal_um();
        for number in [def::CELLS, def::MACROS, def::FILLERS] {
            let [bottom, top] = block(number, first).unwrap().z;
            assert!(0.0 < bottom && bottom < top && top < first, "{}", pdk.id);
        }
    }
}

#[test]
fn the_demo_has_a_stack() {
    let stack = LayoutDocument::synthetic_demo().stack_info();
    assert_eq!(stack.pdk.as_deref(), Some("sky130"));
    check(&stack);
    assert_eq!(stack.layers.last().unwrap().name, "met3");
}

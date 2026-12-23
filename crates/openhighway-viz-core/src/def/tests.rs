use super::*;
use std::path::Path;

/// Excerpt of what OpenROAD writes for a routed SKY130 design, with a macro and a rotated cell.
const ROUTED: &str = r#"VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
PROPERTYDEFINITIONS
  DESIGN note STRING "a ; b" ;
END PROPERTYDEFINITIONS
DIEAREA ( 0 0 ) ( 40000 0 ) ( 40000 20000 ) ( 20000 20000 ) ( 20000 40000 ) ( 0 40000 ) ;
ROW ROW_0 unithd 1380 2720 N DO 10 BY 1 STEP 460 0 ;
ROW ROW_1 unithd 1380 5440 FS DO 20 BY 1 STEP 460 0 ;  # comment ;
TRACKS X 170 DO 109 STEP 340 LAYER met1 ;
TRACKS X 230 DO 80 STEP 460 LAYER met2 ;
VIAS 1 ;
    - via_a + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 2  ;
END VIAS
NONDEFAULTRULES 1 ;
    - wide + LAYER met1 WIDTH 400 SPACING 280 + LAYER met2 WIDTH 600 ;
END NONDEFAULTRULES
COMPONENTS 5 ;
    - FILLER_0 fill_2 + SOURCE DIST + PLACED ( 1380 2720 ) N ;
    - _1_ inv_1 + PLACED ( 2300 2720 ) N ;
    - _2_ inv_1 + FIXED ( 3680 5440 ) E ;
    - ram sram + FIXED ( 20000 1000 ) N ;
    - _3_ inv_1 + UNPLACED ;
END COMPONENTS
PINS 2 ;
    - a[0] + NET a[0] + DIRECTION INPUT + USE SIGNAL
      + PORT
        + LAYER met2 ( -70 -240 ) ( 70 240 )
        + PLACED ( 5000 240 ) S ;
    - VPWR + NET VPWR + SPECIAL + DIRECTION INOUT + USE POWER + PORT + LAYER met2 ( -800 -4000 ) ( 800 4000 ) + FIXED ( 8000 5000 ) N ;
END PINS
SPECIALNETS 1 ;
    - VPWR ( PIN VPWR ) ( * VPB ) + USE POWER
      + ROUTED met1 480 + SHAPE FOLLOWPIN ( 1000 2720 ) ( 9000 * )
      NEW met2 1600 + SHAPE STRIPE ( 8000 1000 ) ( * 9000 )
      NEW met1 0 + SHAPE STRIPE ( 8000 2720 ) via_a DO 2 BY 1 STEP 1000 0
      + RECT met1 ( 0 100 ) ( 50 200 ) ;
END SPECIALNETS
NETS 2 ;
    - n1 ( _1_ A ) ( PIN a[0] ) + USE SIGNAL
      + ROUTED met2 ( 5000 240 ) ( * 3000 ) M1M2_PR
      NEW met1 ( 5000 3000 0 ) ( 6000 * 100 ) RECT ( -70 -200 70 200 ) ;
    - clk ( _2_ A ) + NONDEFAULTRULE wide
      + ROUTED met1 ( 1000 10000 ) ( 2000 * )
      NEW met1 TAPER ( 1000 12000 ) ( 2000 * ) VIRTUAL ( 3000 * ) ;
END NETS
BEGINEXT "tool"
  - odd ( syntax ;
ENDEXT
END DESIGN
"#;

fn sizes() -> TechSizes {
    let mut sizes = TechSizes::default();
    let lef = "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\nEND met1\n\
        VIA v DEFAULT\n  LAYER met1 ;\n  RECT 0 0 1 1 ;\nEND v\n\
        MACRO inv_1\n  CLASS CORE ;\n  SIZE 1.38 BY 2.72 ;\n  PIN A\n    LAYER met1 ;\n  END A\nEND inv_1\n\
        MACRO sram\n  CLASS BLOCK ;\n  SIZE  15 BY 30.5 ;\nEND sram\n";
    sizes.read(lef.as_bytes()).unwrap();
    sizes
}

fn top(library: &Library) -> &RawCell {
    library.cells.last().unwrap()
}

/// Shapes of a layer with all instances resolved, sorted.
fn flat(library: &Library, layer: (u16, u16)) -> Vec<DbuRect> {
    let top = top(library);
    let mut rects = top.shapes.get(&layer).cloned().unwrap_or_default();
    for r in &top.refs {
        let cell = &library.cells[r.cell as usize];
        let shapes = cell.shapes.get(&layer).into_iter().flatten();
        rects.extend(shapes.map(|s| turned(*s, r.matrix, r.origin)));
    }
    rects.sort_unstable();
    rects
}

const MET1: (u16, u16) = (68, 20);
const MET2: (u16, u16) = (69, 20);

#[test]
fn reads_floorplan_cells_and_pins() {
    let library = read(ROUTED.as_bytes(), sizes()).unwrap();
    assert_eq!(library.um_per_dbu, 0.001);
    assert_eq!(top(&library).name, "top");
    let area = |rects: Vec<DbuRect>| -> i64 {
        let sizes = rects.iter().map(|r| [r[2] - r[0], r[3] - r[1]]);
        sizes.map(|[w, h]| i64::from(w) * i64::from(h)).sum()
    };
    assert_eq!(area(flat(&library, DIE)), 1_200_000_000);
    assert_eq!(flat(&library, CORE), [[1380, 2720, 10_580, 8160]]);

    // 1.38 x 2.72 um, the second one lying on its side, with a gap around them.
    assert_eq!(
        flat(&library, CELLS),
        [[2357, 2777, 3623, 5383], [3737, 5497, 6343, 6763]]
    );
    // Unknown size: as high as a row, and up to the next cell.
    assert_eq!(flat(&library, FILLERS), [[1418, 2758, 2262, 5402]]);
    assert_eq!(flat(&library, MACROS), [[20_113, 1113, 34_887, 31_387]]);
    assert_eq!(flat(&library, PINS), [[4930, 0, 5070, 480]]);
}

#[test]
fn reads_wires_and_vias() {
    let library = read(ROUTED.as_bytes(), sizes()).unwrap();
    assert_eq!(
        flat(&library, MET1),
        [
            [0, 100, 50, 200],
            // Non-default rule, then tapered. The virtual part is not a wire.
            [800, 9800, 2200, 10_200],
            [930, 11_930, 2070, 12_070],
            // Power rail without extension.
            [1000, 2480, 9000, 2960],
            // Given extensions of 0 and 100, and a patch.
            [5000, 2930, 6100, 3070],
            [5930, 2800, 6070, 3200],
            // Two vias: two cuts of 150 with a space of 170, enclosed by 85 and 165.
            [7680, 2480, 8320, 2960],
            [8680, 2480, 9320, 2960],
        ]
    );
    let cuts = flat(&library, (68, 44));
    assert_eq!(cuts.len(), 4);
    assert_eq!(cuts[0], [7765, 2645, 7915, 2795]);

    // No width for met2: estimated from the tracks. The via of the LEF becomes a square.
    let half = 104; // 460 * 0.45 / 2
    let met2 = flat(&library, MET2);
    assert!(met2.contains(&[7200, 1000, 8800, 9000]));
    let wire = met2.iter().find(|r| r[3] == 3000 + half).unwrap();
    assert!((wire[0] - (5000 - half)).abs() <= 1, "{wire:?}");
    assert!(met2.contains(&[5000 - half, 3000 - half, 5000 + half, 3000 + half]));
}

#[test]
fn rejects_broken_files() {
    let error = |text: &str| {
        let result = read(text.as_bytes(), TechSizes::default());
        result.map(|_| ()).unwrap_err().to_string()
    };
    assert!(error("").contains("missing"));
    assert!(error("GIF89a \u{0} ;").contains("missing"));
    let cut = &ROUTED[..ROUTED.find("NEW met2 1600").unwrap()];
    assert!(error(cut).contains("ends within SPECIALNETS"));
    let odd = ROUTED.replace("( 2300 2720 )", "( 2300 x )");
    let message = error(&odd);
    assert!(message.contains("line 22"), "{message}");
    assert!(message.contains("found 'x'"), "{message}");
}

#[test]
fn survives_extreme_numbers() {
    let text = ROUTED
        .replace("( 9000 * )", "( 1e300 * )")
        .replace("DO 2 BY 1", "DO 1e9 BY 0")
        .replace("ROWCOL 1 2", "ROWCOL -1 1")
        .replace("STEP 340", "STEP 0");
    read(text.as_bytes(), sizes()).unwrap();
}

#[test]
fn layers_match_those_of_the_gds() {
    let numbers = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        layers::gds_numbers(&names)
    };
    assert_eq!(numbers(&["li1", "met1"]), [(67, 20), (68, 20)]);
    assert_eq!(numbers(&["Metal1", "TopMetal1"]), [(8, 0), (126, 0)]);
    assert_eq!(numbers(&["Metal1", "Metal5"]), [(34, 0), (81, 0)]);
    assert_eq!(numbers(&["M1", "Pad"]), [(19, 0), (1001, 0)]);
    assert_eq!(numbers(&["metal10", "via1"]), [(29, 0), (12, 0)]);
}

#[test]
fn sizes_are_found_next_to_the_layout() {
    let dir = std::env::temp_dir().join(format!("openhighway-def-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let def = dir.join("3_place.def");
    let known = |def: &Path| TechSizes::find(def).unwrap().masters.len();
    assert_eq!(known(&def), 0);
    std::fs::write(dir.join("a.lef"), "MACRO a\n SIZE 1 BY 2 ;\nEND a\n").unwrap();
    assert_eq!(known(&def), 1);
    let cells = "MACRO b\n SIZE 1 BY 2 ;\nEND b\nMACRO c\n SIZE 1 BY 2 ;\nEND c\n";
    std::fs::write(cells_path(&def), cells).unwrap();
    assert_eq!(known(&def), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

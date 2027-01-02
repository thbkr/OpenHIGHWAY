use super::*;
use crate::tests::project;
use openhighway_core::ProjectManifest;

fn rtl(files: &[&str]) -> RtlOptions {
    RtlOptions {
        files: files.iter().map(|file| file.to_string()).collect(),
        ..RtlOptions::default()
    }
}

fn request(project: ProjectManifest) -> LecRequest {
    LecRequest {
        project,
        target_stage: LecTargetStage::PostSynth,
        netlist_path: None,
        hierarchical_blackbox: None,
        use_svf_guidance: None,
    }
}

fn result(marked: &[(&str, &str)]) -> LecResult {
    let lec = Lec {
        request: request(project(&[])),
        workspace_root: PathBuf::new(),
        netlist: None,
        is_custom: false,
        rtl: RtlOptions::default(),
        read: String::new(),
    };
    lec.result(&Finished::of(marked), "top.v".into(), "lec.rpt".into())
}

#[test]
fn yosys_reads_the_rtl_as_the_synthesis_does() {
    let mut options = rtl(&["rtl/a.sv", "rtl/top.sv"]);
    options.include_dirs = vec!["inc".into()];
    options.defines = vec!["FAST".into(), "WIDTH=8'hFF".into()];
    options.parameters = vec![("DEPTH".into(), "4".into())];
    options.drops_initial_values = true;
    assert_eq!(
        read_commands(&options, "top").unwrap(),
        "read_verilog -defer -sv -DFAST -DWIDTH=8'hFF -Iinc rtl/a.sv\n\
         read_verilog -defer -sv -DFAST -DWIDTH=8'hFF -Iinc rtl/top.sv\n\
         chparam -set DEPTH 4 top\n\
         setattr -unset init"
    );
    options.slang = Some(vec!["--std=1800-2023".into()]);
    options.drops_initial_values = false;
    assert_eq!(
        read_commands(&options, "top").unwrap(),
        "read_slang --error-limit 0 --top top -DFAST -DWIDTH=8'hFF -Iinc --std=1800-2023 -G DEPTH=4 rtl/a.sv rtl/top.sv"
    );
}

#[test]
fn options_cannot_add_commands() {
    for word in ["a.v; exec rm", "a b.v", "a.v\nshell", "a.v#", "\"a.v\"", ""] {
        assert!(read_commands(&rtl(&[word]), "top").is_err(), "{word}");
        let mut options = rtl(&["a.v"]);
        options.parameters = vec![("DEPTH".into(), word.into())];
        assert!(read_commands(&options, "top").is_err(), "{word}");
    }
    assert!(read_commands(&rtl(&[]), "top").is_err());
}

#[test]
fn everything_must_be_proven() {
    let passed = result(&[("engine", "eqy"), ("checked", "62"), ("unproven", "0")]);
    assert!(passed.passed);
    assert_eq!(passed.engine, "eqy");
    assert_eq!((passed.checked_points, passed.unproven_points), (62, 0));
    assert_eq!(
        passed.detail,
        "All 62 registers and outputs do the same in the RTL and the netlist."
    );

    let failed = result(&[
        ("engine", "yosys_equiv"),
        ("checked", "62"),
        ("unproven", "2"),
        ("mismatch", "count[3]|gives another value"),
        ("mismatch", "full|gives another value"),
        ("note", "The proof took too long."),
    ]);
    assert!(!failed.passed);
    assert_eq!(failed.engine, "yosys_equiv");
    assert_eq!(failed.mismatches[1].signal, "full");
    assert_eq!(failed.mismatches[1].reason, "gives another value");
    assert_eq!(
        failed.detail,
        "It is not proven that 2 of 62 registers and outputs do the same in the RTL and the netlist: count[3], full. The proof took too long."
    );
}

#[test]
fn macros_are_named() {
    let marked = [
        ("macros", "ram_1k rom "),
        ("checked", "9"),
        ("unproven", "0"),
    ];
    let result = result(&marked);
    assert!(result.passed);
    assert!(
        result.detail.ends_with(
            " netlist. Macros are black boxes, so only what is connected to them has been compared: ram_1k, rom."
        ),
        "{}",
        result.detail
    );
}

#[test]
fn attached_macros_and_guidance_are_part_of_the_result() {
    let marked = [
        ("macros", "sram bandgap io_pad "),
        ("blackbox", "sram"),
        ("blackbox", "bandgap"),
        ("guided", "2"),
        ("checked", "9"),
        ("unproven", "0"),
    ];
    let with = result(&marked);
    assert_eq!(with.blackboxed_macros, ["sram", "bandgap"]);
    assert_eq!(with.svf_guidance_used, Some(true));
    for marked in [&[("guided", "0")][..], &[]] {
        let without = result(marked);
        assert!(without.blackboxed_macros.is_empty());
        assert_eq!(without.svf_guidance_used, Some(false));
    }
}

#[test]
fn guidance_belongs_to_the_netlist() {
    let work = ".openhighway-work/p";
    for (netlist, file, log) in [
        (
            "results/sky130hd/top/base/1_2_yosys.v",
            "results/sky130hd/top/base/1_2_yosys.fsm",
            "logs/sky130hd/top/base/1_2_yosys.txt",
        ),
        (
            "results/sky130hd/top/base/6_final.v",
            "results/sky130hd/top/base/6_final.fsm",
            "logs/sky130hd/top/base/1_2_yosys.txt",
        ),
        (
            "runs/openhighway/06-yosys-synthesis/top.nl.v",
            "runs/openhighway/06-yosys-synthesis/top.fsm",
            "runs/openhighway/*-yosys-synthesis*/yosys-synthesis.log",
        ),
        (
            "runs/openhighway/final/nl/top.nl.v",
            "runs/openhighway/final/nl/top.fsm",
            "runs/openhighway/*-yosys-synthesis*/yosys-synthesis.log",
        ),
    ] {
        let expected = [file, log].map(|file| format!("{work}/{file}"));
        assert_eq!(synthesis_logs(&format!("{work}/{netlist}")), expected);
    }
    // Somebody else has made it.
    assert_eq!(synthesis_logs("net/top.v"), ["net/top.fsm"]);
}

/// The views of the macro `ip`, whose LEF has the pins `a` and `y[1:0]`.
async fn views(
    files: &[(&str, &str)],
    library: Option<&str>,
    hierarchical: Option<bool>,
) -> (Vec<String>, Vec<(String, Option<String>)>) {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = format!("openhighway-lec-views-{}-{count}", std::process::id());
    let root = std::env::temp_dir().join(root);
    let pin = |(name, direction): (&str, &str)| {
        format!(" PIN {name}\n  DIRECTION {direction} ;\n END {name}\n")
    };
    let pins = [("a", "INPUT"), ("y[0]", "OUTPUT"), ("y[1]", "OUTPUT")];
    let lef = format!(
        "MACRO ip\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n{}END ip\n",
        pins.map(pin).concat()
    );
    for (path, text) in files.iter().chain(&[("macros/ip.lef", lef.as_str())]) {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    }
    let mut request = request(project(&[]));
    request.hierarchical_blackbox = hierarchical;
    let ip = serde_json::json!({
        "name": "ip", "lef_path": "macros/ip.lef", "gds_path": "", "lib_path": library
    });
    // Two entries can have the same name.
    let ip: openhighway_core::MacroReference = serde_json::from_value(ip).unwrap();
    request.project.macros = vec![ip.clone(), ip];
    let sources = files.iter().map(|(path, _)| *path);
    let sources: Vec<&str> = sources.filter(|path| path.starts_with("rtl/")).collect();
    let lec = Lec {
        request,
        workspace_root: root.clone(),
        netlist: None,
        is_custom: false,
        rtl: rtl(&sources),
        read: String::new(),
    };
    let target = ExecutionTargetConfig::Local { tool_root: None };
    let runtime = build_runtime(&target, root.clone(), IMAGES);
    let cancel = CancellationToken::new();
    let views = lec.macro_views(&*runtime, &cancel).await.unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(views.names, ["ip"]);
    (views.files, views.defined)
}

#[tokio::test]
async fn macros_have_the_module_that_fits() {
    const TOP: (&str, &str) = ("rtl/top.v", "module top; ip u_ip (); endmodule");
    const PACKAGED: &str = "macros/ip.bb.v";
    let whole = (
        PACKAGED,
        "(* blackbox *) module ip (input a, output [1:0] y); endmodule",
    );
    let other = (
        PACKAGED,
        "(* blackbox *) module ip (input a, output y); endmodule",
    );
    let set = ("rtl/top.v", "module top; ip #(.W(2)) u_ip (); endmodule");
    let own = (
        "rtl/ip.v",
        "module ip (input a, output [1:0] y); assign y = a; endmodule",
    );
    let made = format!("{}/lec/ip.bb.v", work_dir(&project(&[]).id));
    let made = made.as_str();
    const LIBRARY: Option<&str> = Some("macros/ip.lib");
    for (files, library, hierarchical, view) in [
        (&[TOP, whole][..], LIBRARY, None, PACKAGED),
        (&[TOP, whole], None, None, PACKAGED),
        // It has not all pins.
        (&[TOP, other], LIBRARY, None, "macros/ip.lib"),
        (&[TOP, other], None, None, made),
        (&[TOP], LIBRARY, None, "macros/ip.lib"),
        (&[TOP], None, None, made),
        (&[TOP, whole], LIBRARY, Some(false), "macros/ip.lib"),
        // Neither of the two knows the parameter.
        (&[set, whole], LIBRARY, None, made),
    ] {
        let found = views(files, library, hierarchical).await;
        assert_eq!(found, (vec![view.to_string()], vec![]), "{files:?}");
    }
    for (files, library, view) in [
        (&[TOP, own, whole][..], LIBRARY, Some(PACKAGED)),
        (&[TOP, own], LIBRARY, LIBRARY),
        (&[TOP, own], None, None),
        (&[set, own, whole], LIBRARY, None),
    ] {
        let found = views(files, library, None).await;
        let view = view.map(String::from);
        assert_eq!(found, (vec![], vec![("ip".into(), view)]), "{files:?}");
    }
}

#[test]
fn without_numbers_nothing_is_proven() {
    for marked in [
        &[][..],
        &[("checked", "0"), ("unproven", "0")],
        &[("checked", "5")],
        &[("checked", "5"), ("unproven", "all")],
        &[("checked", "5"), ("unproven", "0"), ("mismatch", "q|")],
    ] {
        assert!(!result(marked).passed, "{marked:?}");
    }
}

#[test]
fn other_images_may_have_the_tools_or_the_cells() {
    let docker = |image: &str| ExecutionTargetConfig::Docker {
        image: image.into(),
        mounts: vec!["/pdk:/pdk".into()],
    };
    let places = |target, images| -> Vec<String> {
        let targets = targets(&target, images).into_iter();
        let names = targets.map(|(target, images)| match target {
            ExecutionTargetConfig::Docker { image, mounts } => {
                assert_eq!(mounts, ["/pdk:/pdk"]);
                match image.as_str() {
                    "" | "auto" => format!("{images:?}"),
                    _ => image,
                }
            }
            target => format!("{target:?}"),
        });
        names.collect()
    };
    // The image of the flow comes first.
    let orfs = DockerImageFamily::EDA;
    let named = places(docker("openroad/orfs:latest"), orfs);
    assert_eq!(named, ["openroad/orfs:latest", "[IicOsicTools]"]);
    let found = places(docker("auto"), orfs);
    assert_eq!(found, ["[Orfs, IicOsicTools]", "[IicOsicTools]"]);
    assert_eq!(places(docker(""), IMAGES), ["[IicOsicTools]", "[Orfs]"]);
    let own = places(docker("own/tools"), IMAGES);
    assert_eq!(own, ["own/tools", "[IicOsicTools]", "[Orfs]"]);
    let local = ExecutionTargetConfig::Local { tool_root: None };
    assert_eq!(places(local, orfs).len(), 1);
}

#[test]
fn the_digest_is_about_everything_that_is_read() {
    let root = std::env::temp_dir().join(format!("openhighway-lec-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    write("a.v", "module a; endmodule");
    write("b.v", "module b; endmodule");
    let options = rtl(&["a.v", "b.v"]);
    let first = rtl_digest(&options, &root).unwrap();
    assert_eq!(rtl_digest(&options, &root), Some(first.clone()));
    let mut other = options.clone();
    other.parameters = vec![("DEPTH".into(), "4".into())];
    assert_ne!(rtl_digest(&other, &root).unwrap(), first);
    write("b.v", "module b; wire w; endmodule");
    assert_ne!(rtl_digest(&options, &root).unwrap(), first);
    assert_eq!(rtl_digest(&rtl(&["c.v"]), &root), None);

    // Sources can include headers that are not among them.
    std::fs::create_dir_all(root.join("inc")).unwrap();
    write("inc/width.vh", "`define WIDTH 4");
    let mut options = options;
    options.include_dirs = vec!["inc".into()];
    let first = rtl_digest(&options, &root).unwrap();
    write("inc/notes.txt", "not read");
    assert_eq!(rtl_digest(&options, &root).unwrap(), first);
    write("inc/width.vh", "`define WIDTH 5");
    assert_ne!(rtl_digest(&options, &root).unwrap(), first);

    // Only results about ports with two directions are from before they were read correctly.
    assert_eq!(rtl_digests(&options, &root).unwrap().unreliable, None);
    write("a.v", "module a(inout pad); endmodule");
    let digests = rtl_digests(&options, &root).unwrap();
    assert_ne!(digests.unreliable.unwrap(), digests.now);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn arithmetic_is_tried_as_the_synthesis_builds_it() {
    let known = ["plain", "prefix", "tree", "booth"];
    for backend in ["orfs", "librelane", "other"] {
        let kinds: Vec<&str> = kinds_of_arithmetic(backend).split(' ').collect();
        assert!(kinds.contains(&"plain"), "{backend}");
        let mut parts = kinds.iter().flat_map(|kind| kind.split('_'));
        assert!(parts.all(|part| known.contains(&part)), "{kinds:?}");
    }
    // What these flows do by default comes first.
    assert!(kinds_of_arithmetic("orfs").starts_with("prefix "));
    assert!(kinds_of_arithmetic("librelane").starts_with("booth_tree "));
}

use openhighway_core::{CoreError, ExternalViewerKind, ProjectManifest, RunMetrics, RunRecord};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// Workspace in a temporary directory, with another directory next to it.
struct Fixture {
    base: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("openhighway-ws-{}-{count}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("workspace")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::fs::write(base.join("outside/secret.txt"), "secret").unwrap();
        let base = base.canonicalize().unwrap();
        Self {
            root: base.join("workspace"),
            base,
        }
    }

    fn files(&self) -> Workspace {
        Workspace::open(&self.root).unwrap()
    }

    fn put(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn store(&self, scope: ProjectScope) -> ProjectStore {
        ProjectStore::new(self.root.clone(), scope, self.base.join("recent.json"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn record(project: &ProjectManifest, run_id: &str) -> RunRecord {
    RunRecord {
        run_id: run_id.into(),
        label: project.name.clone(),
        project_id: project.id.clone(),
        backend_id: project.backend_id.clone(),
        pdk: project.pdk.clone(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        duration_secs: Some(1.0),
        succeeded: true,
        metrics: RunMetrics::default(),
    }
}

fn no_leftovers(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(!name.ends_with(".tmp"), "{name} was left behind");
    }
}

#[test]
fn files_are_written_read_moved_and_deleted() {
    let fixture = Fixture::new();
    let files = fixture.files();
    assert!(matches!(
        files.write("rtl/top.v", "x", false),
        Err(CoreError::NotFound(_))
    ));
    let written = files.write("rtl/top.v", "module top;", true).unwrap();
    assert_eq!(
        (written.path.as_str(), written.size_bytes),
        ("rtl/top.v", 11)
    );
    files.write("rtl/top.v", "module top; // ä", false).unwrap();
    let read = files.read("./rtl/top.v").unwrap();
    assert_eq!(read.content, "module top; // ä");
    assert_eq!(read.path, "rtl/top.v");
    assert!(read.modified_at.is_some());
    no_leftovers(&fixture.root.join("rtl"));

    // Absolute paths are fine as long as they are inside.
    let absolute = fixture.root.join("rtl/top.v");
    assert_eq!(
        files.read(absolute.to_str().unwrap()).unwrap().path,
        "rtl/top.v"
    );

    let dir = files.create_dir("sim/data").unwrap();
    assert!(dir.is_dir && dir.size_bytes.is_none());
    assert!(matches!(
        files.create_dir("sim"),
        Err(CoreError::Conflict(_))
    ));
    files.write("sim/tb.v", "tb", false).unwrap();
    assert!(matches!(
        files.rename("rtl/top.v", "sim/tb.v"),
        Err(CoreError::Conflict(_))
    ));
    assert_eq!(files.read("sim/tb.v").unwrap().content, "tb");
    assert!(matches!(
        files.rename("sim", "sim/data/sim"),
        Err(CoreError::Config(_))
    ));
    let moved = files.rename("rtl/top.v", "sim/data/chip.v").unwrap();
    assert_eq!(
        (moved.path.as_str(), &*moved.name),
        ("sim/data/chip.v", "chip.v")
    );

    assert!(matches!(
        files.delete("sim", false),
        Err(CoreError::Conflict(_))
    ));
    files.delete("rtl", false).unwrap();
    files.delete("sim", true).unwrap();
    assert!(files.tree("").unwrap().is_empty());
    assert!(matches!(
        files.delete("sim", true),
        Err(CoreError::NotFound(_))
    ));

    std::fs::write(fixture.root.join("binary"), [0xff, 0xfe]).unwrap();
    assert!(matches!(files.read("binary"), Err(CoreError::Config(_))));
}

#[test]
fn the_tree_is_sorted_and_leaves_out_bulk() {
    let fixture = Fixture::new();
    for path in ["b.v", "A.v", "rtl/z.v", "rtl/ip/a.v", ".git/config"] {
        fixture.put(path, "x");
    }
    fixture.put(".openhighway-work/p1/config.mk", "x");
    let files = fixture.files();
    let paths = |dir: &str| -> Vec<String> {
        let entries = files.tree(dir).unwrap().into_iter();
        entries.map(|e| e.path).collect()
    };
    assert_eq!(
        paths(""),
        [
            ".git",
            ".openhighway-work",
            "rtl",
            "rtl/ip",
            "rtl/ip/a.v",
            "rtl/z.v",
            "A.v",
            "b.v",
        ]
    );
    assert_eq!(paths("rtl/ip"), ["rtl/ip/a.v"]);
    assert_eq!(
        paths(".openhighway-work"),
        [".openhighway-work/p1", ".openhighway-work/p1/config.mk"]
    );
    assert!(matches!(files.tree("nope"), Err(CoreError::NotFound(_))));
}

#[test]
fn paths_cannot_leave_the_workspace() {
    let fixture = Fixture::new();
    fixture.put("a.v", "x");
    let files = fixture.files();
    let secret = fixture.base.join("outside/secret.txt");
    let sibling = format!("{}-other/x", fixture.root.display());
    for path in [
        "../outside/secret.txt",
        "rtl/../../outside/secret.txt",
        "rtl/../a.v",
        "/etc/passwd",
        secret.to_str().unwrap(),
        &sibling,
        "a.v\0",
    ] {
        let rejected = |e: CoreError| assert!(matches!(e, CoreError::Config(_)), "{path}: {e}");
        rejected(files.read(path).unwrap_err());
        rejected(files.write(path, "x", true).unwrap_err());
        rejected(files.create_dir(path).unwrap_err());
        rejected(files.rename("a.v", path).unwrap_err());
        rejected(files.rename(path, "b.v").unwrap_err());
        rejected(files.delete(path, true).unwrap_err());
        rejected(files.tree(path).unwrap_err());
    }
    // The workspace itself is not an entry.
    for path in ["", ".", "./"] {
        assert!(files.delete(path, true).is_err());
        assert!(files.rename(path, "x").is_err());
        assert!(files.write(path, "x", true).is_err());
    }
    assert_eq!(std::fs::read_to_string(secret).unwrap(), "secret");
    assert!(fixture.root.join("a.v").exists());
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_leave_the_workspace() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    fixture.put("rtl/a.v", "inside");
    let outside = fixture.base.join("outside");
    let link = |target: &Path, name: &str| symlink(target, fixture.root.join(name)).unwrap();
    link(&outside, "dir");
    link(Path::new("../outside"), "relative");
    link(&outside.join("secret.txt"), "file.txt");
    link(&outside.join("new.txt"), "dangling.txt");
    link(Path::new("rtl"), "inner");
    link(Path::new("rtl/a.v"), "alias.v");

    let files = fixture.files();
    for path in [
        "dir/secret.txt",
        "relative/secret.txt",
        "file.txt",
        "dangling.txt",
        "dir/new.txt",
    ] {
        assert!(files.read(path).is_err(), "{path}");
        assert!(files.write(path, "overwritten", true).is_err(), "{path}");
        assert!(files.locate(path).is_err(), "{path}");
    }
    let forbidden = files.read("dir/secret.txt").unwrap_err();
    assert!(
        matches!(&forbidden, CoreError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
        "{forbidden}"
    );
    assert!(files.create_dir("dir/x").is_err());
    assert!(files.rename("rtl/a.v", "dir/a.v").is_err());
    assert!(files.rename("dir/secret.txt", "stolen.txt").is_err());
    assert!(files.delete("dir/secret.txt", false).is_err());
    assert!(files.tree("dir").is_err());
    let listed: Vec<String> = files
        .tree("")
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(listed, ["inner", "rtl", "rtl/a.v", "alias.v"]);

    // Links inside keep working and stay links.
    files.write("alias.v", "changed", false).unwrap();
    assert_eq!(files.read("inner/a.v").unwrap().content, "changed");
    assert!(fixture.root.join("alias.v").is_symlink());

    // Deleting a link leaves its target alone, even recursively.
    files.delete("dir", true).unwrap();
    files.delete("file.txt", false).unwrap();
    files.create_dir("bulk").unwrap();
    symlink(&outside, fixture.root.join("bulk/dir")).unwrap();
    files.delete("bulk", true).unwrap();
    let left = std::fs::read_dir(&outside).unwrap().count();
    assert_eq!(left, 1);
    let secret = std::fs::read_to_string(outside.join("secret.txt")).unwrap();
    assert_eq!(secret, "secret");
}

#[cfg(unix)]
#[test]
fn saving_keeps_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fixture.put("run.sh", "old");
    let path = fixture.root.join("run.sh");
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o750)).unwrap();
    fixture.files().write("run.sh", "new", false).unwrap();
    let mode = path.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750);
}

#[test]
fn projects_are_saved_and_opened_in_both_formats() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    let created = store
        .create_from_template("counter_sky130_orfs", "chips", "My Chip")
        .unwrap();
    assert_eq!(created.path, "chips/my_chip.ohw");
    let project = created.project;

    let saved = store.save_as("copies/second", project.clone()).unwrap();
    assert_eq!(saved.path, "copies/second.ohw");
    let text = std::fs::read_to_string(fixture.root.join(&saved.path)).unwrap();
    assert!(text.starts_with("{\n  \"format_version\": 1,\n  \"project\": {"));
    assert_eq!(parse_project(&text).unwrap().updated_at, saved.updated_at);
    no_leftovers(&fixture.root.join("copies"));

    // Files of earlier versions keep their format.
    fixture.put("old.json", &serde_json::to_string(&project).unwrap());
    assert_eq!(store.open("old.json").unwrap().project.id, project.id);
    let mut renamed = project.clone();
    renamed.name = "Renamed".into();
    store.save("old.json", renamed).unwrap();
    let text = std::fs::read_to_string(fixture.root.join("old.json")).unwrap();
    assert!(!text.contains("format_version"));
    assert_eq!(store.open("old.json").unwrap().project.name, "Renamed");

    let recent: Vec<String> = store.recent().into_iter().map(|e| e.path).collect();
    assert_eq!(
        recent,
        ["old.json", "copies/second.ohw", "chips/my_chip.ohw"]
    );
    std::fs::remove_file(fixture.root.join("old.json")).unwrap();
    assert_eq!(store.recent().len(), 2);

    // Nothing but projects is replaced or opened.
    fixture.put("package.json", r#"{"name": "ui"}"#);
    for path in ["package.json", "../x.ohw"] {
        assert!(store.save(path, project.clone()).is_err(), "{path}");
        assert!(store.save_as(path, project.clone()).is_err(), "{path}");
        assert!(store.open(path).is_err(), "{path}");
    }
    assert!(store.save("top.v", project.clone()).is_err());
    assert!(matches!(
        store.open("missing.ohw"),
        Err(CoreError::NotFound(_))
    ));

    let newer = text_with_version(&project, 2);
    let error = parse_project(&newer).unwrap_err().to_string();
    assert!(error.contains("format version 2"), "{error}");
    let broken = text_with_version(&project, 1).replace("\"pdk\"", "\"pkd\"");
    let error = parse_project(&broken).unwrap_err().to_string();
    assert!(error.contains("pdk"), "{error}");
}

fn text_with_version(project: &ProjectManifest, version: u32) -> String {
    serde_json::json!({ "format_version": version, "project": project }).to_string()
}

#[test]
fn opening_a_project_restores_its_runs() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    let created = store
        .create_from_template("opamp_sky130_spice", "", "")
        .unwrap();
    assert!(created.runs.is_empty());
    for id in ["run-1", "run-2"] {
        append_run(&fixture.root, &record(&created.project, id)).unwrap();
    }
    let file = format!("{}/runs.json", work_dir(&created.project.id));
    assert!(fixture.root.join(&file).is_file());
    let opened = store.open(&created.path).unwrap();
    let ids: Vec<&str> = opened.runs.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(ids, ["run-1", "run-2"]);

    // A damaged history does not get in the way, and is not thrown away.
    fixture.put(&file, "[{");
    assert!(load_runs(&fixture.root, &created.project.id).is_err());
    assert!(store.open(&created.path).unwrap().runs.is_empty());
    append_run(&fixture.root, &record(&created.project, "run-3")).unwrap();
    let runs = load_runs(&fixture.root, &created.project.id).unwrap();
    assert_eq!(runs.len(), 1);
    let damaged = fixture.root.join(file).with_extension("damaged.json");
    assert_eq!(std::fs::read_to_string(damaged).unwrap(), "[{");
}

#[test]
fn project_ids_cannot_escape_the_work_directory() {
    assert_eq!(work_dir("demo-1"), ".openhighway-work/demo-1");
    for id in ["..", "../x", "a/b", "", "C:\\x"] {
        let dir = work_dir(id);
        let name = dir.strip_prefix(".openhighway-work/").unwrap();
        assert!(!name.contains(['.', '/', '\\', ':']), "{dir}");
    }
    assert_ne!(work_dir("a/b"), work_dir("a.b"));
}

#[test]
fn projects_elsewhere_change_the_workspace() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::AnyLocation);
    let elsewhere = fixture.base.join("outside/my chips");
    let created = store
        .create_from_template(
            "counter_sky130_librelane",
            elsewhere.to_str().unwrap(),
            "Counter",
        )
        .unwrap();
    let path = elsewhere.join("counter.ohw");
    assert_eq!(Path::new(&created.path), path);
    assert_eq!(store.workspace_root(), elsewhere);
    assert_eq!(created.project.source_files, ["rtl/counter.v"]);

    // Sources may be relative to a directory further up.
    let inner = fixture.root.join("designs/a.ohw");
    fixture.put("rtl/top.v", "module top; endmodule");
    let mut project = created.project.clone();
    project.source_files = vec!["rtl/top.v".into()];
    let saved = store.save_as(inner.to_str().unwrap(), project).unwrap();
    assert_eq!(Path::new(&saved.path), inner);
    assert_eq!(store.workspace_root(), elsewhere);
    store.open(&saved.path).unwrap();
    assert_eq!(store.workspace_root(), fixture.root);
    store.open(path.to_str().unwrap()).unwrap();
    assert_eq!(store.workspace_root(), elsewhere);
    assert_eq!(store.recent()[0].path, path.to_str().unwrap());

    // Servers never leave their workspace.
    let server = fixture.store(ProjectScope::Workspace);
    assert!(server.open(path.to_str().unwrap()).is_err());
    let outside = elsewhere.to_str().unwrap();
    let created = server.create_from_template("counter_sky130_orfs", outside, "x");
    assert!(created.is_err());
}

#[test]
fn templates_never_replace_files() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    for template in templates() {
        let created = store
            .create_from_template(&template.id, &template.id, "Demo 1")
            .unwrap();
        assert_eq!(created.path, format!("{}/demo_1.ohw", template.id));
        assert_eq!(created.project.backend_id, template.backend_id);
        for source in &created.project.source_files {
            assert!(fixture.root.join(source).is_file(), "{source}");
        }
        let again = store.create_from_template(&template.id, &template.id, "Demo 1");
        assert!(matches!(again, Err(CoreError::Conflict(_))));
        // Another project in the same directory shares the sources and nothing else.
        let other = store
            .create_from_template(&template.id, &template.id, "Demo 2")
            .unwrap();
        assert_ne!(other.project.id, created.project.id);
    }
    fixture.put("own/rtl/counter.v", "// mine");
    let refused = store.create_from_template("counter_sky130_orfs", "own", "x");
    assert!(matches!(refused, Err(CoreError::Conflict(_))));
    assert!(!fixture.root.join("own/x.ohw").exists());
    for (template, dir) in [("nope", "a"), ("counter_sky130_orfs", "with space")] {
        assert!(store.create_from_template(template, dir, "x").is_err());
    }
}

#[test]
fn finds_the_checkpoints_of_both_digital_flows() {
    let fixture = Fixture::new();
    let find = || stage_checkpoints(&fixture.root, "p1").unwrap();
    assert!(find().is_empty());

    let run = ".openhighway-work/p1/runs/openhighway";
    for path in [
        "06-yosys-synthesis/top.nl.v",
        "13-openroad-floorplan/top.def",
        "20-openroad-generatepdn/top.def",
        "20-openroad-generatepdn/top.odb",
        "33-openroad-detailedplacement/top.def",
        "101-openroad-detailedplacement/top.def",
        "final/def/top.def",
        "final/odb/top.odb",
        "final/gds/top.gds",
    ] {
        fixture.put(&format!("{run}/{path}"), "x");
    }
    let found = find();
    let stages: Vec<&str> = found.iter().map(|c| c.node_id.as_str()).collect();
    assert_eq!(stages, ["floorplan", "place", "signoff"]);
    let def = |i: usize| found[i].def_path.clone().unwrap();
    assert_eq!(def(0), format!("{run}/20-openroad-generatepdn/top.def"));
    assert_eq!(
        def(1),
        format!("{run}/101-openroad-detailedplacement/top.def")
    );
    assert_eq!(
        found[2].gds_path.as_deref(),
        Some(&*format!("{run}/final/gds/top.gds"))
    );

    let results = ".openhighway-work/p1/results/sky130hd/top/base";
    for path in ["2_1_floorplan.odb", "2_floorplan.odb", "2_floorplan.def"] {
        fixture.put(&format!("{results}/{path}"), "x");
    }
    fixture.put(&format!("{results}/3_place.def"), "");
    let found = find();
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].odb_path.as_deref(),
        Some(&*format!("{results}/2_floorplan.odb"))
    );
    assert_eq!(
        found[0].def_path.as_deref(),
        Some(&*format!("{results}/2_floorplan.def"))
    );

    // Newer than the results of ORFS. Files that are gone are left out.
    fixture.put(
        ".openhighway-work/p1/stages.json",
        &format!(
            r#"{{ "inputs": [], "stages": [
                {{ "node_id": "synth", "label": "Synthesis", "last_step": 12 }},
                {{ "node_id": "floorplan", "label": "Floorplan", "last_step": 23, "warnings": false,
                   "def_path": "{run}/13-openroad-floorplan/top.def", "odb_path": "{run}/gone.odb" }}
            ] }}"#
        ),
    );
    let found = find();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].node_id, "floorplan");
    assert_eq!(
        found[0].def_path.as_deref(),
        Some(&*format!("{run}/13-openroad-floorplan/top.def"))
    );
    assert_eq!(found[0].odb_path, None);
}

#[test]
fn sweeps_are_replaced_while_they_run() {
    let fixture = Fixture::new();
    let sweep = |id: &str, completed| openhighway_core::SweepRecord {
        sweep_id: id.into(),
        project_id: "p1".into(),
        name: String::new(),
        backend_id: String::new(),
        pdk: String::new(),
        axes: vec![],
        started_at: chrono::Utc::now(),
        finished_at: None,
        completed,
        cancelled: false,
        points: vec![],
    };
    let (first, second) = (sweep("a", false), sweep("b", false));
    for record in [&first, &second] {
        save_sweep(&fixture.root, record).unwrap();
    }
    let finished = openhighway_core::SweepRecord {
        completed: true,
        ..first
    };
    save_sweep(&fixture.root, &finished).unwrap();
    let load = || {
        let sweeps = load_sweeps(&fixture.root, "p1").unwrap().into_iter();
        sweeps
            .map(|s| (s.sweep_id, s.completed))
            .collect::<Vec<_>>()
    };
    assert_eq!(load(), [("a".into(), true), ("b".into(), false)]);

    let file = format!("{}/sweeps.json", work_dir("p1"));
    fixture.put(&file, "[{");
    assert!(load_sweeps(&fixture.root, "p1").is_err());
    save_sweep(&fixture.root, &second).unwrap();
    assert_eq!(load(), [("b".into(), false)]);
    let damaged = fixture.root.join(file).with_extension("damaged.json");
    assert_eq!(std::fs::read_to_string(damaged).unwrap(), "[{");
}

#[test]
fn viewers_only_get_files_they_can_show() {
    use ExternalViewerKind::*;
    let fixture = Fixture::new();
    let files = fixture.files();
    for path in [
        "a b.gds",
        "2_floorplan.def",
        "2_floorplan.odb",
        "3.def",
        "run.tcl",
    ] {
        fixture.put(path, "x");
    }
    let plan = |kind, path: &str| viewer::plan(&files, kind, path);

    let klayout = plan(KLayout, "a b.gds").unwrap();
    assert_eq!(klayout.args, [fixture.root.join("a b.gds")]);
    assert!(klayout.env.is_empty());
    let openroad = plan(OpenRoadGui, "2_floorplan.def").unwrap();
    assert_eq!(openroad.args[0], "-gui");
    assert_eq!(openroad.env[0].1, fixture.root.join("2_floorplan.odb"));

    assert!(matches!(
        plan(OpenRoadGui, "3.def"),
        Err(CoreError::NotFound(_))
    ));
    for (kind, path) in [
        (OpenRoadGui, "run.tcl"),
        (Xschem, "run.tcl"),
        (Surfer, "a b.gds"),
        (KLayout, "../outside/secret.txt"),
        (KLayout, "-r"),
    ] {
        assert!(plan(kind, path).is_err(), "{path}");
    }
}

#[cfg(unix)]
#[test]
fn viewers_that_fail_to_start_are_reported() {
    let launch = |programs: &[&str], arg: &str| {
        let launch = viewer::ViewerLaunch {
            programs: programs.iter().map(PathBuf::from).collect(),
            args: vec![arg.into()],
            env: vec![],
        };
        launch.start("Viewer", "example.org")
    };
    assert_eq!(
        launch(&["openhighway-missing", "sleep"], "3").unwrap(),
        "sleep 3"
    );
    assert!(matches!(
        launch(&["openhighway-missing"], "x"),
        Err(CoreError::NotFound(_))
    ));
    let failed = launch(&["ls"], "/openhighway missing").unwrap_err();
    assert!(failed.to_string().contains("closed at once"), "{failed}");
}

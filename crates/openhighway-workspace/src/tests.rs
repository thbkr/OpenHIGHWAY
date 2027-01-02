use openhighway_core::{
    CoreError, CreateProjectRequest, DesignDomain, ExecutionTargetConfig, ExternalViewerKind,
    ImportFilesRequest, ImportFilesResponse, LogLine, LogSeverity, ProjectFileEnvelope,
    ProjectManifest, Result, RunMetrics, RunRecord,
};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// Workspace in a temporary directory, with another directory next to it.
pub(crate) struct Fixture {
    base: PathBuf,
    pub(crate) root: PathBuf,
}

impl Fixture {
    pub(crate) fn new() -> Self {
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

    pub(crate) fn files(&self) -> Workspace {
        Workspace::open(&self.root).unwrap()
    }

    pub(crate) fn put(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub(crate) fn store(&self, scope: ProjectScope) -> ProjectStore {
        ProjectStore::new(self.root.clone(), scope, self.base.join("recent.json"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

pub(crate) fn record(project: &ProjectManifest, run_id: &str) -> RunRecord {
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
        config_snapshot: None,
        sources_fingerprint: None,
        target_node_id: None,
        layout_snapshot_path: None,
        report_snapshot_path: None,
        sim_view: None,
        floorplan_snapshot: None,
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

    assert_eq!(files.files_in("").unwrap(), ["A.v", "b.v"]);
    assert_eq!(files.files_in("rtl").unwrap(), ["rtl/z.v"]);
    for refused in ["nope", "A.v", "../other"] {
        assert!(files.files_in(refused).is_err(), "{refused}");
    }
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

#[test]
fn headers_are_found_from_the_include_directory_on() {
    let dirs = |files: &[&str]| {
        let files: Vec<String> = files.iter().map(|file| file.to_string()).collect();
        include_dirs(&files)
    };
    let found = dirs(&[
        "sources/rtl/top.v",
        "sources/include/bus/defs.vh",
        "sources/include/size.svh",
        "ip/x/a.svh",
        "b.vh",
    ]);
    let wanted = ["sources/include/bus", "sources/include", "ip/x", "."];
    assert_eq!(found, wanted);
    assert!(dirs(&["include/top.v"]).is_empty());
}

#[test]
fn files_can_be_moved_into_new_directories() {
    let fixture = Fixture::new();
    fixture.put("rtl/a.v", "a");
    fixture.put("rtl/b.v", "b");
    let files = fixture.files();
    let moved = files.rename("rtl/a.v", "sources/rtl/core/a.v").unwrap();
    assert_eq!(moved.path, "sources/rtl/core/a.v");
    assert_eq!(files.read("sources/rtl/core/a.v").unwrap().content, "a");
    let moved = files.rename("rtl", "old/rtl").unwrap();
    assert!(moved.is_dir);
    assert!(!fixture.root.join("rtl").exists());

    // Mistakes leave nothing behind.
    let missing = files.rename("none.v", "new/none.v").unwrap_err();
    assert!(missing.to_string().contains("'none.v'"), "{missing}");
    assert!(files.rename("old", "old/new/old").is_err());
    let below_a_file = files.rename("old/rtl/b.v", "sources/rtl/core/a.v/b.v");
    assert!(below_a_file.is_err());
    assert!(!fixture.root.join("new").exists() && !fixture.root.join("old/new").exists());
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
    assert!(files.rename("rtl/a.v", "dir/new/a.v").is_err());
    assert!(!outside.join("new").exists());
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

/// Editors on Windows put it in front of the text, but it is not a part of that.
#[test]
fn projects_may_begin_with_a_byte_order_mark() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    let created = store.create_from_template("counter_sky130_orfs", "", "My Chip");
    let created = created.unwrap();
    let text = std::fs::read_to_string(fixture.root.join(&created.path)).unwrap();
    let old = serde_json::to_string(&created.project).unwrap();
    for (path, text) in [("marked.ohw", text), ("marked.json", old)] {
        fixture.put(path, &format!("\u{feff}{text}"));
        let opened = store.open(path).unwrap();
        assert_eq!(opened.project.id, created.project.id);
        let read = read_project(&fixture.root.join(path)).unwrap();
        assert_eq!(read.id, created.project.id);
        // The hash is that of the file, so this is not taken for a change by somebody else.
        let hash = opened.file_hash.as_deref();
        store.save(path, opened.project, hash).unwrap();
        let text = std::fs::read_to_string(fixture.root.join(path)).unwrap();
        assert!(text.starts_with('{'));
    }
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
    store.save("old.json", renamed, None).unwrap();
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
        assert!(store.save(path, project.clone(), None).is_err(), "{path}");
        assert!(store.save_as(path, project.clone()).is_err(), "{path}");
        assert!(store.open(path).is_err(), "{path}");
    }
    assert!(store.save("top.v", project.clone(), None).is_err());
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

    // Damaged files are told in words that everybody understands, wherever they are opened.
    let text = serde_json::to_string_pretty(&project).unwrap();
    let conflict = format!("{{\n<<<<<<< HEAD\n{}", &text[1..]);
    for (content, expected) in [
        (
            &text[..text.len() / 2],
            "is corrupted: it breaks off at line",
        ),
        ("{\n  \"id\": oops\n}", "invalid JSON at line 2, column"),
        (&conflict, "unresolved merge conflict of Git at line 2"),
        (" \n", "the project file is empty"),
        (
            "{}",
            "is not that of a complete project: missing field `id`",
        ),
    ] {
        fixture.put("bad.ohw", content);
        let read = read_project(&fixture.root.join("bad.ohw")).unwrap_err();
        for error in [read, store.open("bad.ohw").unwrap_err()] {
            let error = error.to_string();
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("bad.ohw'"), "{error}");
            assert!(!error.contains("serialization error"), "{error}");
            assert_eq!(error.matches("configuration error").count(), 1, "{error}");
        }
    }
}

fn text_with_version(project: &ProjectManifest, version: u32) -> String {
    serde_json::json!({ "format_version": version, "project": project }).to_string()
}

/// The hash of a file as other programs compute it.
fn sha256(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    Some(format!(
        "{:x}",
        Sha256::digest(std::fs::read(path).unwrap())
    ))
}

/// Saves a project at `path` with and without changes by others in between. `file` is where it is.
fn check_conflicts(store: &ProjectStore, path: &str, file: &Path) {
    let opened = store.open(path).unwrap();
    assert_eq!(opened.file_hash, sha256(file));
    assert_eq!(opened.file_hash.as_ref().unwrap().len(), 64);
    let project = |name: &str| ProjectManifest {
        name: name.into(),
        ..opened.project.clone()
    };
    let save = |name: &str, hash: &Option<String>| store.save(path, project(name), hash.as_deref());
    let name = || read_project(file).unwrap().name;
    let refused = |hash: &Option<String>| {
        let error = save("Refused", hash).unwrap_err();
        assert!(matches!(&error, CoreError::Conflict(_)), "{error}");
        assert_eq!(
            error.to_string(),
            "conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded"
        );
    };

    // One save after the other.
    let first = save("First", &opened.file_hash).unwrap();
    assert_eq!(first.file_hash, sha256(file));
    assert_ne!(first.file_hash, opened.file_hash);
    let second = save("Second", &first.file_hash).unwrap();
    assert_eq!(second.file_hash, sha256(file));
    assert_eq!(name(), "Second");

    // The version before the last one is outdated, too.
    refused(&first.file_hash);
    refused(&Some(String::new()));
    assert_eq!(name(), "Second");

    // Somebody else changes the file, even if only its formatting, or damages it.
    let text = std::fs::read_to_string(file).unwrap();
    for other in [
        text.replace("Second", "Theirs"),
        format!("{text}\n"),
        format!("<<<<<<< HEAD\n{text}"),
        String::new(),
    ] {
        std::fs::write(file, &other).unwrap();
        refused(&second.file_hash);
        assert_eq!(std::fs::read_to_string(file).unwrap(), other);
        // The user wants to keep their own version.
        let forced = save("Mine", &None).unwrap();
        assert_eq!(forced.file_hash, sha256(file));
        assert_eq!(name(), "Mine");
        save("Second", &forced.file_hash).unwrap();
    }

    let last = store.open(path).unwrap().file_hash;
    std::fs::remove_file(file).unwrap();
    refused(&last);
    assert!(!file.exists());
    let forced = save("Mine", &None).unwrap();
    assert_eq!(forced.file_hash, sha256(file));
    no_leftovers(file.parent().unwrap());
}

#[test]
fn changes_by_others_are_not_overwritten() {
    let fixture = Fixture::new();
    for scope in [ProjectScope::Workspace, ProjectScope::AnyLocation] {
        let store = fixture.store(scope);
        let dir = format!("{scope:?}");
        let created = store
            .create_from_template("counter_sky130_orfs", &dir, "Chip")
            .unwrap();
        let file = fixture.root.join(&dir).join("chip.ohw");
        assert_eq!(created.file_hash, sha256(&file));
        let copy = format!("{dir}/copy.ohw");
        let copied = store.save_as(&copy, created.project.clone()).unwrap();
        assert_eq!(copied.file_hash, sha256(&fixture.root.join(&copy)));

        check_conflicts(&store, &created.path, &file);
    }
}

#[test]
fn changes_by_others_are_not_overwritten_outside_of_the_workspace() {
    let fixture = Fixture::new();
    let created = fixture
        .store(ProjectScope::Workspace)
        .create_from_template("counter_sky130_orfs", "", "Chip")
        .unwrap();
    let store = fixture.store(ProjectScope::AnyLocation);
    let file = fixture.base.join("outside/chip.ohw");
    let path = file.to_str().unwrap();
    let saved = store.save_as(path, created.project.clone()).unwrap();
    assert_eq!(saved.file_hash, sha256(&file));

    // The workspace stays another directory than the one of the file.
    assert_eq!(store.workspace_root(), fixture.root);
    let error = store
        .save(path, created.project.clone(), created.file_hash.as_deref())
        .unwrap_err();
    assert!(error.to_string().contains("PROJECT_CONFLICT:"), "{error}");
    assert_eq!(saved.file_hash, sha256(&file));
    let again = store.save(path, created.project, saved.file_hash.as_deref());
    assert_eq!(again.unwrap().file_hash, sha256(&file));
    assert_eq!(store.workspace_root(), fixture.root);

    check_conflicts(&store, path, &file);
}

#[cfg(unix)]
#[test]
fn a_linked_project_is_compared_and_replaced_at_its_target() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::AnyLocation);
    let created = store
        .create_from_template("counter_sky130_orfs", "", "Chip")
        .unwrap();
    let target = fixture.root.join("chip.ohw");
    let link = fixture.base.join("outside/link.ohw");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let path = link.to_str().unwrap();
    let save = |hash: Option<&str>| store.save(path, created.project.clone(), hash);
    let saved = save(created.file_hash.as_deref()).unwrap();
    assert_eq!(saved.file_hash, sha256(&target));
    assert!(save(created.file_hash.as_deref()).is_err());
    save(None).unwrap();
    assert!(link.symlink_metadata().unwrap().is_symlink());
}

#[test]
fn only_one_of_several_windows_can_save_the_same_version() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    let created = store
        .create_from_template("counter_sky130_orfs", "", "Chip")
        .unwrap();
    let start = std::sync::Barrier::new(8);
    let saved = std::thread::scope(|scope| {
        let windows: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let project = created.project.clone();
                    start.wait();
                    store.save(&created.path, project, created.file_hash.as_deref())
                })
            })
            .collect();
        let results = windows.into_iter().map(|window| window.join().unwrap());
        results.filter(|result| result.is_ok()).count()
    });
    assert_eq!(saved, 1);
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

    let id = &created.project.id;
    set_lvs_errors(&fixture.root, id, "run-2", 3).unwrap();
    let errors = |i: usize| {
        let runs = load_runs(&fixture.root, id).unwrap();
        runs[i].metrics.digital.as_ref().and_then(|d| d.lvs_errors)
    };
    assert_eq!((errors(0), errors(1)), (None, Some(3)));
    let unknown = set_lvs_errors(&fixture.root, id, "run-9", 0);
    assert!(matches!(unknown, Err(CoreError::NotFound(_))));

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
    assert_eq!(created.project.source_files, ["sources/rtl/counter.v"]);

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
    fixture.put("own/sources/rtl/counter.v", "// mine");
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
    // GDSII counts if there are both.
    let oasis = format!("{run}/final/oas/top.oas");
    fixture.put(&oasis, "x");
    assert_eq!(find()[2].gds_path, found[2].gds_path);
    std::fs::remove_file(fixture.root.join(run).join("final/gds/top.gds")).unwrap();
    assert_eq!(find()[2].gds_path, Some(oasis));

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
fn projects_only_have_checkpoints_of_their_own() {
    let fixture = Fixture::new();
    let sibling = ".openhighway-work/blinky";
    for path in [
        "results/sky130hd/blinky/base/2_floorplan.def",
        "results/sky130hd/blinky/base/6_final.gds",
        "runs/openhighway/final/gds/blinky.gds",
    ] {
        fixture.put(&format!("{sibling}/{path}"), "x");
    }
    fixture.put("blinky/outputs/run-1/blinky.gds", "x");
    let find = |id: &str| stage_checkpoints(&fixture.root, id).unwrap();
    assert_eq!(find("blinky").len(), 2);
    // They have never run, whether they have a run directory or not.
    std::fs::create_dir_all(fixture.root.join(".openhighway-work/fresh")).unwrap();
    for id in ["fresh", "blink", "blinky2", "", ".", "..", "../blinky"] {
        assert!(find(id).is_empty(), "{id}");
    }

    // Copied from the run directory of the other one.
    let layout = |path: &str| {
        format!(
            r#"{{ "inputs": [], "stages": [
                {{ "node_id": "floorplan", "label": "Floorplan", "def_path": "{path}" }}
            ] }}"#
        )
    };
    let own = ".openhighway-work/fresh/runs/openhighway/13-openroad-floorplan/top.def";
    fixture.put(own, "x");
    let foreign = format!("{sibling}/results/sky130hd/blinky/base/2_floorplan.def");
    let around = format!(".openhighway-work/fresh/../../{foreign}");
    let absolute = fixture.root.join(&foreign);
    for (path, count) in [
        (own, 1),
        (&foreign, 0),
        (&around, 0),
        (absolute.to_str().unwrap(), 0),
    ] {
        fixture.put(".openhighway-work/fresh/stages.json", &layout(path));
        assert_eq!(find("fresh").len(), count, "{path}");
    }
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
fn only_the_latest_regressions_stay() {
    let fixture = Fixture::new();
    let record = |index: i64| openhighway_core::RegressionRecord {
        reg_id: format!("reg-{index:02}"),
        project_id: "p1".into(),
        collect_coverage: false,
        total_tests: 1,
        completed_tests: 0,
        passed_tests: 0,
        failed_tests: 0,
        started_at: chrono::Utc::now() + chrono::TimeDelta::seconds(index),
        finished_at: None,
        completed: false,
        cancelled: false,
        results: vec![],
        coverage: None,
    };
    let waveform = |index| format!("{}/w.fst", regression_dir("p1", &record(index).reg_id));
    for index in 1..=21 {
        fixture.put(&waveform(index), "data");
        save_regression(&fixture.root, &record(index)).unwrap();
    }
    let finished = openhighway_core::RegressionRecord {
        completed: true,
        ..record(21)
    };
    save_regression(&fixture.root, &finished).unwrap();
    let saved = load_regressions(&fixture.root, "p1").unwrap();
    assert_eq!(saved.len(), 20);
    assert_eq!(saved[0].reg_id, "reg-02");
    assert!(saved[19].completed);
    assert!(!fixture.root.join(waveform(1)).exists());
    assert!(fixture.root.join(waveform(2)).exists());
    assert_eq!(load_regressions(&fixture.root, "p2").unwrap().len(), 0);

    // Whatever somebody has written there, only directories of regressions are deleted.
    let outside = openhighway_core::RegressionRecord {
        reg_id: "../../..".into(),
        ..record(-1)
    };
    save_regression(&fixture.root, &outside).unwrap();
    assert!(fixture.root.join(waveform(2)).exists());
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
    let plan = |kind, path: &str| viewer::plan(&files, kind, path, &Default::default(), &[]);

    let klayout = plan(KLayout, "a b.gds").unwrap();
    // With `-e`, it can change the layout.
    let expected = ["-e".into(), fixture.root.join("a b.gds")];
    assert_eq!(klayout.args, expected);
    assert!(klayout.env.is_empty());
    // Nobody has told which PDK it is.
    assert_eq!(klayout.note, None);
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
        (Magic, "2_floorplan.def"),
        (KLayout, "../outside/secret.txt"),
        (VsCode, "../outside/secret.txt"),
        (VsCode, ""),
        (KLayout, "-r"),
    ] {
        assert!(plan(kind, path).is_err(), "{path}");
    }
}

/// What a viewer is started with. The workspace is `W`, and the directory of PDKs `P`.
fn viewer_command(
    fixture: &Fixture,
    kind: ExternalViewerKind,
    path: &str,
    options: serde_json::Value,
) -> Result<(String, viewer::ViewerLaunch)> {
    let options = serde_json::from_value(options).unwrap();
    let pdks = fixture.base.join("pdks");
    let roots = [fixture.base.join("none"), pdks.clone()];
    let launch = viewer::plan(&fixture.files(), kind, path, &options, &roots)?;
    let args = launch.args.iter().map(|arg| {
        let arg = arg.to_str().unwrap().replace(pdks.to_str().unwrap(), "P");
        arg.replace(fixture.root.to_str().unwrap(), "W")
    });
    Ok((args.collect::<Vec<_>>().join(" "), launch))
}

#[test]
fn viewers_get_the_settings_of_the_pdk() {
    use ExternalViewerKind::*;
    let fixture = Fixture::new();
    for file in [
        "sky130A/libs.tech/xschem/xschemrc",
        "sky130A/libs.tech/klayout/tech/sky130A.lyp",
        "sky130A/libs.tech/magic/sky130A.magicrc",
        "gf180mcuD/libs.tech/xschem/xschemrc",
        "gf180mcuD/libs.tech/klayout/tech/gf180mcu.lyp",
        "gf180mcuD/libs.tech/magic/gf180mcuD.magicrc",
        "ihp-sg13g2/libs.tech/xschem/xschemrc",
        "ihp-sg13g2/libs.tech/klayout/tech/sg13g2.lyp",
        "ihp-sg13g2/libs.tech/magic/ihp-sg13g2.magicrc",
        "old/libs.tech/klayout/old.lyp",
    ] {
        fixture.put(&format!("../pdks/{file}"), "");
    }
    for file in [
        "a/ota.sch",
        "a/ota.mag",
        "a/ota.gds",
        "a/ota.def",
        "a/x.lyrdb",
    ] {
        fixture.put(file, "");
    }
    let command = |kind, path: &str, pdk: &str| {
        let options = serde_json::json!({ "pdk": pdk, "cell_name": null, "line": null });
        viewer_command(&fixture, kind, path, options).unwrap()
    };
    let names = [
        ("sky130A", "sky130A", "sky130A"),
        ("sky130hd", "sky130A", "sky130A"),
        ("gf180", "gf180mcuD", "gf180mcu"),
        ("gf180mcuD", "gf180mcuD", "gf180mcu"),
        ("ihp-sg13g2", "ihp-sg13g2", "sg13g2"),
    ];
    for (pdk, name, layers) in names {
        let tech = format!("P/{name}/libs.tech");
        let (args, xschem) = command(Xschem, "a/ota.sch", pdk);
        assert_eq!(args, format!("--rcfile {tech}/xschem/xschemrc W/a/ota.sch"));
        // Its symbols are next to it.
        assert_eq!(xschem.directory, Some(fixture.root.join("a")));
        assert_eq!(xschem.note, None);
        let env = |name| xschem.env.iter().find(|(n, _)| *n == name).unwrap();
        assert_eq!(env("PDK_ROOT").1, fixture.base.join("pdks"));
        assert_eq!(env("PDK").1, name);
        for path in ["a/ota.gds", "a/ota.def"] {
            let (args, _) = command(KLayout, path, pdk);
            let expected = format!("-e -l {tech}/klayout/tech/{layers}.lyp W/{path}");
            assert_eq!(args, expected);
        }
        for path in ["a/ota.mag", "a/ota.gds"] {
            let (args, _) = command(Magic, path, pdk);
            let expected = format!("-rcfile {tech}/magic/{name}.magicrc W/{path}");
            assert_eq!(args, expected);
        }
    }
    let (args, _) = command(KLayout, "a/ota.gds", "old");
    assert_eq!(args, "-e -l P/old/libs.tech/klayout/old.lyp W/a/ota.gds");
    for file in ["a/ota.oas", "a/OTA.OASIS", "a/ota.gdsii"] {
        fixture.put(file, "");
        let (args, _) = command(KLayout, file, "old");
        assert_eq!(
            args,
            format!("-e -l P/old/libs.tech/klayout/old.lyp W/{file}")
        );
    }
    // It has no layers.
    assert_eq!(command(KLayout, "a/x.lyrdb", "sky130A").0, "-e W/a/x.lyrdb");

    // Files open without the PDK, too.
    for pdk in ["asap7", "", "../pdks/sky130A", "sky130B"] {
        let (args, launch) = command(Xschem, "a/ota.sch", pdk);
        assert_eq!(args, "W/a/ota.sch", "{pdk}");
        assert!(launch.env.is_empty());
        assert_eq!(command(KLayout, "a/ota.gds", pdk).0, "-e W/a/ota.gds");
        assert_eq!(command(Magic, "a/ota.mag", pdk).0, "W/a/ota.mag");
        // People should not wonder why it looks different than in the built-in viewers.
        for (kind, path, name) in [
            (KLayout, "a/ota.gds", "KLayout"),
            (Xschem, "a/ota.sch", "Xschem"),
            (Magic, "a/ota.mag", "Magic"),
        ] {
            let note = command(kind, path, pdk).1.note;
            let expected = format!("no {name} settings of the PDK '{pdk}'");
            let is_expected = note.as_ref().is_some_and(|note| note.contains(&expected));
            assert_eq!(is_expected, !pdk.is_empty(), "{note:?}");
        }
        assert_eq!(command(KLayout, "a/x.lyrdb", pdk).1.note, None);
        assert_eq!(command(VsCode, "a/ota.sch", pdk).1.note, None);
    }
}

#[test]
fn viewers_show_the_cell_or_the_line() {
    use ExternalViewerKind::*;
    let fixture = Fixture::new();
    for file in ["ota.mag", "ota.gds", "rtl/a b.sv", "notes", "a[exit].gds"] {
        fixture.put(file, "");
    }
    let command = |kind, path: &str, options: serde_json::Value| {
        viewer_command(&fixture, kind, path, options).map(|(args, _)| args)
    };
    let magic = |path: &str, cell: &str| {
        command(Magic, path, serde_json::json!({ "cell_name": cell })).unwrap()
    };
    assert_eq!(magic("ota.gds", "ota_core"), "W/ota.gds ota_core");
    assert_eq!(magic("ota.mag", "ota_core"), "W/ota.mag");
    // Those would be other files, options, or Tcl.
    for cell in ["", "../x", "a.tcl", "-dnull", "[exit]", "a b", "$env(HOME)"] {
        assert_eq!(magic("ota.gds", cell), "W/ota.gds", "{cell}");
    }
    let error = command(Magic, "a[exit].gds", serde_json::json!({})).unwrap_err();
    assert!(error.to_string().contains("must not contain"), "{error}");

    let code = |path: &str, line: serde_json::Value| {
        command(VsCode, path, serde_json::json!({ "line": line })).unwrap()
    };
    assert_eq!(code("rtl/a b.sv", 42.into()), "-g W/rtl/a b.sv:42");
    assert_eq!(code("rtl/a b.sv", 1.into()), "-g W/rtl/a b.sv:1");
    assert_eq!(code("rtl/a b.sv", 0.into()), "W/rtl/a b.sv");
    assert_eq!(code("rtl/a b.sv", serde_json::Value::Null), "W/rtl/a b.sv");
    // It shows every file as text.
    assert_eq!(code("notes", 3.into()), "-g W/notes:3");
    assert!(command(VsCode, "rtl", serde_json::json!({})).is_err());
}

#[cfg(unix)]
#[test]
fn viewers_start_where_their_file_is() {
    let fixture = Fixture::new();
    fixture.put("a b/x.sch", "");
    let directory = fixture.root.join("a b");
    let launch = viewer::ViewerLaunch {
        programs: vec!["sh".into()],
        args: vec!["-c".into(), "echo \"$PWD $(pwd) $PDK\" > out.txt".into()],
        env: vec![("PDK", "sky130A".into())],
        directory: Some(directory.clone()),
        note: None,
    };
    launch.start("Viewer", "example.org").unwrap();
    let written = std::fs::read_to_string(directory.join("out.txt")).unwrap();
    let directory = directory.to_str().unwrap();
    assert_eq!(written, format!("{directory} {directory} sky130A\n"));
}

#[cfg(unix)]
#[test]
fn viewers_that_fail_to_start_are_reported() {
    let launch = |programs: &[&str], arg: &str| {
        let launch = viewer::ViewerLaunch {
            programs: programs.iter().map(PathBuf::from).collect(),
            args: vec![arg.into()],
            ..Default::default()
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

#[test]
fn viewers_are_looked_up_without_starting_them() {
    use ExternalViewerKind::*;
    let all = external_viewers();
    let kinds: Vec<_> = all.iter().map(|status| status.viewer).collect();
    let expected = [OpenRoadGui, KLayout, Surfer, Xschem, Magic, VsCode];
    assert_eq!(kinds, expected);
    for status in all {
        assert_eq!(status.available, status.path.is_some());
        assert!(!status.hint.is_empty());
    }

    let hint = |kind, is_windows| viewer::status(kind, None, is_windows).hint;
    assert_eq!(
        hint(OpenRoadGui, true),
        "OpenROAD runs inside Docker \u{2014} use built-in Layout Viewer or Netlist Inspector"
    );
    assert!(hint(OpenRoadGui, false).contains("not installed on this computer"));
    assert!(hint(KLayout, true).contains("https://www.klayout.de"));
    assert!(hint(Magic, false).contains("http://opencircuitdesign.com/magic/"));
    assert!(hint(Magic, true).contains("no version for Windows"));
    assert!(hint(VsCode, true).contains("https://code.visualstudio.com"));
    let found = viewer::status(Surfer, Some("/opt/surfer".into()), false);
    assert!(found.available);
    assert_eq!(found.path.as_deref(), Some("/opt/surfer"));
    assert!(found.hint.contains("/opt/surfer"));
}

fn import(store: &ProjectStore, sources: &[&str], target_dir: &str) -> Result<ImportFilesResponse> {
    store.import_files(&ImportFilesRequest {
        source_paths: sources.iter().map(|s| s.to_string()).collect(),
        target_dir: target_dir.into(),
    })
}

#[test]
fn files_of_the_computer_are_imported() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::AnyLocation);
    let host = fixture.base.join("outside");
    for (path, content) in [
        ("ip/a.sv", "a"),
        ("ip/sub/b.sv", "b"),
        ("ip/.git/config", ""),
        ("ip/.hidden", ""),
        ("ip/target/x.v", ""),
        ("top.v", "top"),
    ] {
        std::fs::create_dir_all(host.join(path).parent().unwrap()).unwrap();
        std::fs::write(host.join(path), content).unwrap();
    }
    let outside = |path: &str| host.join(path).to_string_lossy().into_owned();
    let sources = [outside("ip"), outside("top.v"), outside("none.v")];
    let sources = sources.each_ref().map(String::as_str);

    let imported = import(&store, &sources, "rtl/vendor").unwrap();
    let expected = [
        "rtl/vendor/ip/a.sv",
        "rtl/vendor/ip/sub/b.sv",
        "rtl/vendor/top.v",
    ];
    assert_eq!(imported.imported_paths, expected);
    assert_eq!(imported.skipped.len(), 4, "{:?}", imported.skipped);
    assert!(imported.skipped[3].ends_with("none.v: does not exist"));
    let file = fixture.files().read("rtl/vendor/ip/sub/b.sv").unwrap();
    assert_eq!(file.content, "b");

    // The same again changes nothing. Other content is kept.
    fixture.put("rtl/vendor/top.v", "mine");
    let again = import(&store, &sources, "rtl/vendor").unwrap();
    assert_eq!(again.imported_paths, expected[..2]);
    assert!(again.skipped[4].contains("'rtl/vendor/top.v' already exists"));
    let file = fixture.files().read("rtl/vendor/top.v").unwrap();
    assert_eq!(file.content, "mine");

    // Files that already are where they should be.
    let inside = fixture.root.join("rtl/vendor");
    let inside = import(&store, &[inside.to_str().unwrap()], "rtl").unwrap();
    assert_eq!(inside.imported_paths, expected);
    let around = import(&store, &[fixture.base.to_str().unwrap()], "rtl").unwrap();
    assert!(around.imported_paths.is_empty());
    assert!(around.skipped[0].ends_with("contains the directory to copy to"));

    for target in ["../outside", "/tmp", "rtl/vendor/top.v"] {
        let result = import(&store, &sources, target);
        assert!(matches!(result, Err(CoreError::Config(_))), "{target}");
    }
    assert!(import(&store, &["/"], "rtl").is_err());
}

#[test]
fn servers_only_import_from_the_workspace() {
    let fixture = Fixture::new();
    fixture.put("vendor/a.v", "a");
    let store = fixture.store(ProjectScope::Workspace);
    let imported = import(&store, &["vendor/a.v"], "src").unwrap();
    assert_eq!(imported.imported_paths, ["src/a.v"]);
    let imported = import(&store, &["vendor"], "rtl").unwrap();
    assert_eq!(imported.imported_paths, ["rtl/vendor/a.v"]);

    let secret = fixture.base.join("outside/secret.txt");
    for source in [secret.to_str().unwrap(), "../outside/secret.txt", ""] {
        let result = import(&store, &[source], "rtl");
        assert!(matches!(result, Err(CoreError::Config(_))), "{source}");
    }
}

#[cfg(unix)]
#[test]
fn imports_do_not_follow_links_inside_directories() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let host = fixture.base.join("outside");
    std::fs::create_dir(host.join("ip")).unwrap();
    symlink(host.join("secret.txt"), host.join("ip/link.v")).unwrap();
    symlink(host.join("secret.txt"), host.join("chosen.v")).unwrap();
    symlink(&host, fixture.root.join("escape")).unwrap();
    let store = fixture.store(ProjectScope::AnyLocation);
    let (dir, chosen) = (host.join("ip"), host.join("chosen.v"));

    let sources = [dir.to_str().unwrap(), chosen.to_str().unwrap()];
    let imported = import(&store, &sources, "rtl").unwrap();
    // The user has chosen the second one.
    assert_eq!(imported.imported_paths, ["rtl/chosen.v"]);
    assert_eq!(imported.skipped.len(), 1);

    fixture.put("a.v", "");
    let store = fixture.store(ProjectScope::Workspace);
    assert!(import(&store, &["a.v"], "escape").is_err());
    assert!(!host.join("a.v").exists());
    assert!(import(&store, &["escape/secret.txt"], "rtl").is_err());
}

#[test]
fn large_files_are_written_in_one_step() {
    let fixture = Fixture::new();
    let files = fixture.files();
    let write = |path: &str, text: &str, fails: bool| {
        files.write_with(path, true, |file| {
            file.write_all(text.as_bytes())?;
            // Nobody sees it before it is complete.
            let seen = std::fs::read_to_string(fixture.root.join(path)).ok();
            match fails {
                true => Err(CoreError::Cancelled),
                false => Ok(seen),
            }
        })
    };
    let (written, seen) = write("out/a.zip", "first", false).unwrap();
    assert_eq!(
        (written.path.as_str(), written.size_bytes, seen),
        ("out/a.zip", 5, None)
    );
    let (_, seen) = write("out/a.zip", "second", false).unwrap();
    assert_eq!(seen.as_deref(), Some("first"));
    assert!(matches!(
        write("out/a.zip", "third", true),
        Err(CoreError::Cancelled)
    ));
    let mut text = String::new();
    files
        .open_file("out/a.zip")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "second");
    assert_eq!(
        std::fs::read_dir(fixture.root.join("out")).unwrap().count(),
        1
    );

    assert!(matches!(
        write("../a.zip", "", false),
        Err(CoreError::Config(_))
    ));
    assert!(matches!(
        write("out", "", false),
        Err(CoreError::Conflict(_))
    ));
    assert!(matches!(files.open_file("out"), Err(CoreError::Config(_))));
    assert!(matches!(
        files.open_file("out/b.zip"),
        Err(CoreError::NotFound(_))
    ));
}

#[test]
fn cleaning_keeps_the_history() {
    let fixture = Fixture::new();
    let work = work_dir("p");
    let clean = |keep| clean_work_dir(&fixture.root, "p", keep).unwrap();
    assert_eq!(clean(true).removed_bytes, 0);
    let put_all = || {
        fixture.put(&format!("{work}/runs.json"), "[]");
        fixture.put(&format!("{work}/sweeps.json"), "[ ]");
        fixture.put(&format!("{work}/regressions.json"), "[]");
        fixture.put(&format!("{work}/autotune.json"), "[]");
        fixture.put(&format!("{work}/regressions/reg-1/w.fst"), "");
        fixture.put(&format!("{work}/config.mk"), "12345");
        fixture.put(&format!("{work}/results/6_final.gds"), "1234567");
        // Sources of the project, which may have been edited.
        fixture.put(&format!("{work}/padring/chip.v"), "");
    };
    put_all();
    fixture.put(".openhighway-work/p2/config.mk", "");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        fixture.base.join("outside"),
        fixture.root.join(&work).join("l"),
    )
    .unwrap();

    let cleaned = clean(true);
    assert!(cleaned.cleaned && cleaned.removed_bytes >= 12);
    let left = std::fs::read_dir(fixture.root.join(&work)).unwrap();
    assert_eq!(left.count(), 5);
    assert!(fixture.root.join(&work).join("padring/chip.v").exists());
    assert!(fixture.base.join("outside/secret.txt").exists());

    put_all();
    assert_eq!(clean(false).removed_bytes, 21);
    assert!(!fixture.root.join(&work).exists());
    assert!(fixture.root.join(".openhighway-work/p2/config.mk").exists());
}

#[test]
fn trials_of_the_auto_tuner_go_with_the_history() {
    let fixture = Fixture::new();
    let clean = |id, keep| clean_work_dir(&fixture.root, id, keep).unwrap();
    let time = "20251225T091500123";
    let trial = |id: &str, index: u32| work_dir(&format!("{id}-tune-{time}-7-{index}"));
    // The id of the second project has a hash in the names of its directories.
    let trials = [trial("p", 1), trial("p", 12), trial("my chip", 1)];
    let others = [
        work_dir("p2"),
        trial("p2", 1),
        // Belong to other projects, although their names start alike.
        trial("p-tune", 1),
        work_dir("p-tune-1"),
        work_dir("p-tune-up-1-2"),
        work_dir(&format!("p-tune-{time}-7-1-copy")),
        // Not the directory of the project `my chip`.
        trial("my_chip", 1),
        // Not trials of the tuner.
        work_dir(&format!("p-sweep-{time}-7-1")),
    ];
    for path in trials.iter().chain(&others) {
        fixture.put(&format!("{path}/6_final.gds"), "12345");
    }
    let exists = |path: &String| fixture.root.join(path).exists();
    assert_eq!(clean("p", true).removed_bytes, 0);
    assert!(trials.iter().all(exists));
    // Even if there is nothing else.
    assert_eq!(clean("p", false).removed_bytes, 10);
    assert_eq!(trials.each_ref().map(exists), [false, false, true]);
    assert_eq!(clean("my chip", false).removed_bytes, 5);
    assert!(!exists(&trials[2]));
    for path in &others {
        assert!(exists(path), "{path}");
    }
}

#[cfg(not(windows))]
#[test]
fn file_managers_never_open_the_file_itself() {
    let fixture = Fixture::new();
    let args = |path: &str, is_dir, is_macos| {
        let launch = reveal::launch(Path::new(path), is_dir, is_macos);
        let args = launch.args.iter().map(|a| a.to_str().unwrap());
        args.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(args("/w/rtl/a.sh", false, false), "/w/rtl");
    assert_eq!(args("/w/rtl", true, false), "/w/rtl");
    assert_eq!(args("/w/rtl/a.sh", false, true), "-R /w/rtl/a.sh");
    assert_eq!(args("/w/rtl", true, true), "/w/rtl");
    assert_eq!(args("/w/x.app", true, true), "-R /w/x.app");

    let reveal = |path: &str| reveal(&fixture.files(), path).unwrap_err();
    assert!(matches!(reveal("none.v"), CoreError::NotFound(_)));
    assert!(matches!(reveal("../outside"), CoreError::Config(_)));
}

#[test]
fn explorer_gets_usual_paths() {
    for (path, expected) in [
        (r"\\?\C:\w\a b.v", r"C:\w\a b.v"),
        (r"\\?\UNC\lab\w", r"\\lab\w"),
        (r"C:\w", r"C:\w"),
    ] {
        assert_eq!(reveal::explorer_path(path), expected);
    }
}

fn line(seq: u64, node: Option<&str>, text: &str) -> LogLine {
    LogLine {
        seq,
        timestamp: "2026-01-02T03:04:05Z".parse().unwrap(),
        node_id: node.map(String::from),
        severity: LogSeverity::Stdout,
        text: text.into(),
    }
}

#[test]
fn logs_are_kept_for_people_and_for_the_application() {
    let fixture = Fixture::new();
    let load = |id: &str| load_run_log(&fixture.root, id);
    assert!(load("run-1").unwrap().is_empty());

    let log = RunLog::create(&fixture.root, "run-1").unwrap();
    log.append(&[line(2, Some("synth"), "ä \"b\""), line(3, None, "done")])
        .unwrap();
    // Nodes that run in parallel may write in any order. The log can be read all the time.
    log.append(&[line(1, Some("synth"), "first")]).unwrap();
    let texts: Vec<String> = load("run-1").unwrap().into_iter().map(|l| l.text).collect();
    assert_eq!(texts, ["first", "ä \"b\"", "done"]);
    let shown = std::fs::read_to_string(fixture.root.join("logs/run-1.log")).unwrap();
    assert_eq!(
        shown,
        "[03:04:05] [synth] [stdout] ä \"b\"\n[03:04:05] [run] [stdout] done\n[03:04:05] [synth] [stdout] first\n"
    );

    // The application may have been stopped in the middle of a line.
    let file = fixture.root.join("logs/run-1.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("{\"seq\": 4, \"time");
    std::fs::write(&file, text).unwrap();
    assert_eq!(load("run-1").unwrap().len(), 3);
    // Only the last lines of very long logs are returned.
    let lines = crate::logs::load(&fixture.root, "run-1", 2).unwrap();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].text.contains("1 earlier lines"), "{lines:?}");

    for wrong in ["", "../run-1", "a/b", "..", ".hidden", "a\\b", "C:x"] {
        assert!(matches!(load(wrong), Err(CoreError::Config(_))), "{wrong}");
        assert!(RunLog::create(&fixture.root, wrong).is_err());
    }
}

#[test]
fn logs_and_outputs_stay_when_results_are_deleted() {
    let fixture = Fixture::new();
    let work = work_dir("chip");
    for file in ["runs.json", "sweeps.json", "results/a.gds"] {
        fixture.put(&format!("{work}/{file}"), "[]");
    }
    fixture.put("outputs/run-1/a.gds", "gds");
    let log = RunLog::create(&fixture.root, "run-1").unwrap();
    log.append(&[line(1, None, "x")]).unwrap();
    clean_work_dir(&fixture.root, "chip", true).unwrap();
    assert!(!fixture.root.join(&work).join("results").exists());
    assert!(fixture.root.join(&work).join("runs.json").is_file());
    assert!(fixture.root.join(&work).join("sweeps.json").is_file());
    assert_eq!(load_run_log(&fixture.root, "run-1").unwrap().len(), 1);
    assert!(fixture.root.join("outputs/run-1/a.gds").is_file());
}

/// Two projects in directories of their own, one inside of another one, and two that share a directory.
#[test]
fn projects_know_their_directories() {
    let fixture = Fixture::new();
    let mut template: ProjectManifest = serde_json::from_value(serde_json::json!({
        "id": "", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": "top", "source_files": [], "target": { "kind": "local" }, "config": {},
        "macros": [], "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    let mut put = |path: &str, id: &str, sources: &[&str]| {
        template.id = id.into();
        template.source_files = sources.iter().map(|s| s.to_string()).collect();
        let text = match path.ends_with(".ohw") {
            true => serde_json::to_string(&ProjectFileEnvelope::new(template.clone())),
            false => serde_json::to_string(&template),
        };
        fixture.put(path, &text.unwrap());
    };
    put("a/a.ohw", "a", &["a/rtl/top.v"]);
    put("b/old.json", "b", &["b/rtl/top.v"]);
    put("b/variant/v.ohw", "v", &[]);
    put("shared/one.ohw", "one", &[]);
    put("shared/two.ohw", "two", &["shared/two.sdc"]);
    // Neither a copy of results nor another file is a project.
    put("outputs/run-1/a.ohw", "a", &[]);
    fixture.put("b/package.json", "{\"name\": \"x\"}");
    fixture.put("b/broken.ohw", "{\"backend_id\"");

    let files = fixture.files();
    let find = |id: &str, listed: &[&str]| {
        let listed: Vec<String> = listed.iter().map(|s| s.to_string()).collect();
        ProjectDirs::find(&files, id, &listed).unwrap()
    };
    let paths = |dirs: &ProjectDirs| {
        let sdc = dirs.generated_file("constraints", "top.sdc");
        (dirs.dir().to_string(), sdc, dirs.generated_dir("padring"))
    };
    let own = |dir: &str| {
        let sdc = format!("{dir}/constraints/top.sdc");
        (dir.to_string(), sdc, format!("{dir}/padring"))
    };
    let shared = |id: &str, dir: &str, sdc: &str| {
        let padring = format!(".openhighway-work/{id}/padring");
        (dir.to_string(), sdc.to_string(), padring)
    };
    let a = find("a", &["a/rtl/top.v"]);
    assert_eq!(paths(&a), own("a"));
    assert!(a.is_exclusive() && a.has("a/tb/tb.v") && a.has("a"));
    assert!(!a.has("ab/tb.v") && !a.has("b/tb.v") && !a.has("tb.v"));
    assert!(a.is_foreign("b/tb.v") && !a.is_foreign("lib/x.v"));

    let b = find("b", &[]);
    assert_eq!(paths(&b), own("b"));
    assert!(b.has("b/tb.v") && !b.has("b/variant/tb.v"));
    let v = find("v", &[]);
    assert_eq!(paths(&v), own("b/variant"));
    assert!(v.has("b/variant/tb.v") && !v.has("b/tb.v") && !v.is_foreign("b/tb.v"));

    let one = find("one", &[]);
    let sdc = "shared/constraints/one_top.sdc";
    assert_eq!(paths(&one), shared("one", "shared", sdc));
    assert!(!one.is_exclusive());
    assert!(one.is_listed_elsewhere("shared/two.sdc") && !one.is_listed_elsewhere("shared/x"));

    // Projects without a file are where their sources are.
    for (listed, dir) in [
        (
            &["designs/fifo/rtl/a.v", "designs/fifo/sim/tb.v"][..],
            "designs/fifo",
        ),
        (&["designs/fifo/fifo.v"], "designs/fifo"),
        (&["fifo/src/verilog/a.v"], "fifo"),
        (&["rtl/a.v", "tb/a_tb.v"], ""),
        (&["x/a.v", "y/b.v"], ""),
        (&["/pdk/cells.v"], ""),
        (&[], ""),
    ] {
        let new = find("new", listed);
        assert!(
            new.dir() == dir && !new.is_exclusive(),
            "{listed:?}: {new:?}"
        );
        let sdc = new.generated_file("constraints", "top.sdc");
        assert!(sdc.ends_with("constraints/new_top.sdc"), "{sdc}");
    }

    // The workspace itself is for everyone.
    put("root.ohw", "id with spaces", &["a/rtl/top.v"]);
    let root = find("id with spaces", &[]);
    assert!(root.is_exclusive() && root.has("tb.v") && !root.has("a/tb.v"));
    let sdc = root.generated_file("constraints", "top.sdc");
    assert!(
        is_plain_path(&sdc) && sdc.starts_with("constraints/id_with_spaces-"),
        "{sdc}"
    );
    assert!(
        root.generated_dir("padring")
            .starts_with(".openhighway-work/id_with_spaces-")
    );

    // The copy that has the files is meant.
    put("copy/a.ohw", "a", &["copy/rtl/top.v"]);
    assert_eq!(find("a", &["a/rtl/top.v"]).dir(), "a");
    assert_eq!(find("a", &["copy/rtl/top.v"]).dir(), "copy");
}

fn new_project(destination: &Path, imports: &[&str]) -> CreateProjectRequest {
    CreateProjectRequest {
        name: "Amp".into(),
        destination_dir: destination.to_str().unwrap().into(),
        domain: DesignDomain::Analog,
        backend_id: "spice".into(),
        pdk: "sky130A".into(),
        top_module: None,
        clock_port: None,
        target: None,
        import_paths: imports.iter().map(|p| p.to_string()).collect(),
        copy_sources: true,
    }
}

#[test]
fn circuits_become_projects_that_keep_their_workspace() {
    let fixture = Fixture::new();
    fixture.put("a/amp.spice", "* amp\n.SUBCKT amp in out\n.ends\n");
    fixture.put("a/readme.md", "x");
    let source = fixture.root.join("a");
    let destination = fixture.base.join("amp");
    let request = new_project(&destination, &[source.to_str().unwrap()]);
    let store = fixture.store(ProjectScope::AnyLocation);
    let scan = |_: &[(String, String)], _: Option<&str>, _: &[openhighway_core::MacroReference]| {
        unreachable!("there is no RTL")
    };
    // The directory of these tests is a temporary one.
    let created = store.create_project(&request, &scan);
    assert!(matches!(created, Err(CoreError::Config(_))));
    assert!(!destination.exists());
    let opened = store.create_project_outside(&request, &scan, &[]).unwrap();
    assert_eq!(opened.project.source_files, ["sources/analog/amp.spice"]);
    assert_eq!(opened.project.top_module, "amp");
    assert_eq!(
        matches!(opened.project.target, ExecutionTargetConfig::Local { .. }),
        !cfg!(windows)
    );

    // An empty project fits to every workspace, but belongs to its own.
    let above = fixture.store(ProjectScope::AnyLocation);
    let inner = fixture.root.join("inner");
    let empty = above
        .create_project_outside(&new_project(&inner, &[]), &scan, &[])
        .unwrap();
    let store = fixture.store(ProjectScope::AnyLocation);
    store.open(&empty.path).unwrap();
    assert_eq!(store.workspace_root(), inner);
}

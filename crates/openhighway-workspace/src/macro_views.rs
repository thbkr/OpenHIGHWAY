//! Views of hard macros that no project uses any more.
//!
//! Whoever replaces the files of a macro gets the new ones in a directory of their own, `macros/<name>/views-<UUID>`
//! next to the project file, because the old ones may still be needed. Once no project refers to such a directory,
//! nobody finds it again. Directories with any other name, such as `views-backup`, are those of the user.

use openhighway_core::OHW_EXTENSION;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::files::Workspace;
use crate::paths::{WORK_ROOT, has_extension, portable};
use crate::projects::LEGACY_EXTENSION;

const MACROS_DIR: &str = "macros";
const VIEWS_PREFIX: &str = "views-";
/// The number of digits in each part of a UUID.
const UUID_PARTS: [usize; 5] = [8, 4, 4, 4, 12];

/// Entries that are looked at. In a larger directory, such as the home directory of somebody, no project may be missed
/// either, so nothing is unused there.
const MAX_ENTRIES: usize = 100_000;

/// Far more than any project needs. Other JSON files can be large.
const MAX_LEGACY_BYTES: u64 = 1024 * 1024;

/// Something could not be read, so nobody knows whether it needs any views.
struct Unknown;

/// A project file, even one of a later version.
struct Manifest {
    /// Relative to the workspace. Empty for the workspace itself.
    dir: PathBuf,
    id: Option<String>,
    saved: SystemTime,
    /// Every text in it, since settings can refer to files as well.
    texts: Vec<String>,
}

/// Directories with views that no project file of the workspace mentions, next to the project files and in the
/// workspace itself.
///
/// None of them if there is any doubt. That is the case if a project file cannot be read, or if the project
/// `project_id`, whose results are being deleted, has no file in the workspace. Those that were imported after any of
/// the projects next to them was saved are left out as well, because they may belong to changes of that project that
/// are not saved yet.
pub(crate) fn unused_views(workspace: &Workspace, project_id: &str) -> Vec<PathBuf> {
    find_unused(workspace, project_id).unwrap_or_default()
}

fn find_unused(workspace: &Workspace, project_id: &str) -> Result<Vec<PathBuf>, Unknown> {
    let files = project_files(workspace)?;
    let projects = files.iter().filter(|file| is_project(file));
    let dirs = projects.filter_map(|file| file.parent());
    let dirs: BTreeSet<&Path> = dirs.chain([Path::new("")]).collect();
    let mut views: Vec<(&Path, PathBuf)> = Vec::new();
    for dir in dirs {
        views.extend(
            views_in(workspace, dir)?
                .into_iter()
                .map(|path| (dir, path)),
        );
    }
    if views.is_empty() {
        return Ok(vec![]);
    }

    let manifests = files.iter().map(|file| Manifest::read(workspace, file));
    let manifests = manifests.collect::<Result<Vec<_>, _>>()?;
    let manifests: Vec<Manifest> = manifests.into_iter().flatten().collect();
    let is_own = |m: &Manifest| m.id.as_deref() == Some(project_id);
    if !manifests.iter().any(is_own) {
        return Err(Unknown);
    }
    let oldest_save = manifests.iter().map(|m| m.saved).min().ok_or(Unknown)?;
    let unused = views.into_iter().filter(|(dir, path)| {
        // Any of the projects next to the views may be open with changes that are not saved. It is not known which one
        // they were imported for, so the one that was saved least recently counts. If there is none, they are of a
        // project that was only saved afterwards, somewhere else.
        let beside = manifests.iter().filter(|m| m.dir == *dir);
        let saved = beside.map(|m| m.saved).min().unwrap_or(oldest_save);
        let is_settled = modified(workspace, path).is_ok_and(|time| time <= saved);
        is_settled && !manifests.iter().any(|m| m.mentions(path))
    });
    Ok(unused.map(|(_, path)| path).collect())
}

fn is_project(file: &Path) -> bool {
    has_extension(&portable(file), &[OHW_EXTENSION])
}

fn modified(workspace: &Workspace, path: &Path) -> Result<SystemTime, Unknown> {
    let metadata = workspace.dir.metadata(path).map_err(|_| Unknown)?;
    let time = metadata.modified().map_err(|_| Unknown)?;
    Ok(time.into_std())
}

/// All files of the workspace that may be projects by their names.
fn project_files(workspace: &Workspace) -> Result<Vec<PathBuf>, Unknown> {
    let mut pending = vec![PathBuf::new()];
    let mut files = Vec::new();
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for (path, is_dir) in entries(workspace, &dir)? {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(Unknown);
            }
            if is_dir {
                let name = path.file_name().unwrap_or_default();
                if name != ".git" && name != WORK_ROOT {
                    pending.push(path);
                }
            } else if has_extension(&portable(&path), &[OHW_EXTENSION, LEGACY_EXTENSION]) {
                files.push(path);
            }
        }
    }
    Ok(files)
}

/// What is in a directory, and whether that is a directory itself. Links are none.
fn entries(workspace: &Workspace, dir: &Path) -> Result<Vec<(PathBuf, bool)>, Unknown> {
    let listing = match dir.as_os_str().is_empty() {
        true => workspace.dir.entries(),
        false => workspace.dir.read_dir(dir),
    };
    let entries = listing.map_err(|_| Unknown)?.map(|entry| {
        let entry = entry.map_err(|_| Unknown)?;
        let kind = entry.file_type().map_err(|_| Unknown)?;
        Ok((dir.join(entry.file_name()), kind.is_dir()))
    });
    entries.collect()
}

/// Whether the application has given this name to a directory with views: `views-` and a UUID, like in `macroImport.ts`
/// of the UI. The case of the letters does not matter.
fn is_views(name: &str) -> bool {
    let is_part = |(part, digits): (&str, usize)| {
        part.len() == digits && part.bytes().all(|b| b.is_ascii_hexdigit())
    };
    let id = name.split_at_checked(VIEWS_PREFIX.len());
    id.is_some_and(|(prefix, id)| {
        let parts = id.split('-');
        prefix.eq_ignore_ascii_case(VIEWS_PREFIX)
            && parts.clone().count() == UUID_PARTS.len()
            && parts.zip(UUID_PARTS).all(is_part)
    })
}

/// All `macros/<name>/views-<UUID>` in a directory.
fn views_in(workspace: &Workspace, dir: &Path) -> Result<Vec<PathBuf>, Unknown> {
    let macros = dir.join(MACROS_DIR);
    let metadata = workspace.dir.symlink_metadata(&macros);
    if !metadata.is_ok_and(|metadata| metadata.is_dir()) {
        return Ok(vec![]);
    }
    let dirs = |dir: &Path| {
        let entries = entries(workspace, dir)?.into_iter();
        let dirs = entries.filter_map(|(path, is_dir)| is_dir.then_some(path));
        Ok(dirs.collect::<Vec<_>>())
    };
    let mut found = Vec::new();
    for name in dirs(&macros)? {
        found.extend(dirs(&name)?.into_iter().filter(|views| {
            let name = views.file_name().and_then(|name| name.to_str());
            name.is_some_and(is_views) && views.to_str().is_some()
        }));
    }
    found.sort();
    Ok(found)
}

impl Manifest {
    /// None if it is another JSON file.
    fn read(workspace: &Workspace, file: &Path) -> Result<Option<Self>, Unknown> {
        let is_legacy = !is_project(file);
        let metadata = workspace.dir.metadata(file).map_err(|_| Unknown)?;
        if is_legacy && metadata.len() > MAX_LEGACY_BYTES {
            return Ok(None);
        }
        let text = workspace.read_lossy(file.to_str().ok_or(Unknown)?);
        let text = text.map_err(|_| Unknown)?;
        if is_legacy && !text.contains("\"backend_id\"") {
            return Ok(None);
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let value: Value = serde_json::from_str(text).map_err(|_| Unknown)?;
        let project = value.get("project").unwrap_or(&value);
        let id = project.get("id").and_then(Value::as_str);
        let mut texts = Vec::new();
        collect_texts(&value, &mut texts);
        let targets = texts.iter().filter_map(|text| {
            // Paths may go through links.
            let path = workspace.relative(text).ok()?;
            Some(portable(&workspace.dir.canonicalize(path).ok()?))
        });
        let targets: Vec<String> = targets.collect();
        texts.extend(targets);
        Ok(Some(Self {
            dir: file.parent().unwrap_or(Path::new("")).into(),
            id: id.map(String::from),
            saved: modified(workspace, file)?,
            texts: texts.iter().map(|text| comparable(text)).collect(),
        }))
    }

    /// Whether anything in it refers to a directory with views. Paths are relative to the workspace that the project
    /// was saved in, which may be another one than this, so only their ends are compared.
    fn mentions(&self, views: &Path) -> bool {
        let views = comparable(&portable(views));
        let mut parts = views.rsplit('/');
        let id = parts.next().unwrap_or_default();
        let end = match parts.next() {
            Some(name) if name.is_ascii() => format!("{name}/{id}"),
            _ => id.to_string(),
        };
        self.texts.iter().any(|text| has_path(text, &end))
    }
}

/// Paths that are the same on some system become the same text.
fn comparable(text: &str) -> String {
    let text = text.to_lowercase().replace('\\', "/");
    text.replace("/./", "/").replace("//", "/")
}

/// Whether a text, which may be a list of files, has a path in it.
fn has_path(text: &str, path: &str) -> bool {
    let is_part_of_name =
        |c: char| c.is_ascii_alphanumeric() || !c.is_ascii() || ['-', '_', '.'].contains(&c);
    text.match_indices(path).any(|(start, _)| {
        let (before, after) = (&text[..start], &text[start + path.len()..]);
        !before.ends_with(is_part_of_name) && !after.starts_with(is_part_of_name)
    })
}

fn collect_texts(value: &Value, texts: &mut Vec<String>) {
    match value {
        Value::String(text) => texts.push(text.clone()),
        Value::Array(values) => values.iter().for_each(|value| collect_texts(value, texts)),
        Value::Object(values) => {
            for (key, value) in values {
                // Settings that are maps may have paths there.
                texts.push(key.clone());
                collect_texts(value, texts);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean_work_dir;
    use crate::tests::Fixture;
    use serde_json::json;
    #[cfg(unix)]
    use std::time::Duration;

    /// Views as the application names them.
    fn views(dir: &str, number: u32) -> String {
        format!("{dir}/views-4f0c2a5e-6d1b-4c53-9a0e-1f2d{number:08x}")
    }

    /// A project file with references to files.
    fn save(fixture: &Fixture, path: &str, id: &str, files: Value) {
        let mut project = json!({
            "id": id, "name": id, "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
            "top_module": "top", "source_files": [], "target": { "kind": "local" }, "config": {},
            "macros": [], "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let files = files.as_object().unwrap().clone();
        project.as_object_mut().unwrap().extend(files);
        let text = match path.ends_with(".ohw") {
            true => json!({ "format_version": 1, "project": project }),
            false => project,
        };
        fixture.put(path, &text.to_string());
    }

    fn reference(name: &str, dir: &str) -> Value {
        json!([{
            "name": name, "lef_path": format!("{dir}/{name}.lef"), "gds_path": format!("{dir}/{name}.gds"),
            "lib_path": null, "origin_um": null, "orientation": null,
        }])
    }

    /// Three bytes of views in each directory.
    fn import(fixture: &Fixture, dirs: &[impl AsRef<str>]) {
        for dir in dirs {
            fixture.put(&format!("{}/a.lef", dir.as_ref()), "lef");
        }
    }

    fn left(fixture: &Fixture, dirs: &[impl AsRef<str>]) -> Vec<String> {
        let dirs = dirs.iter().map(|dir| dir.as_ref().to_string());
        dirs.filter(|dir| fixture.root.join(dir).exists()).collect()
    }

    /// Changes when a file or a directory was written, in seconds after some time in the past.
    #[cfg(unix)]
    fn written(fixture: &Fixture, path: &str, seconds: u64) {
        // Directories can only be opened for reading.
        let file = std::fs::File::open(fixture.root.join(path)).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds);
        file.set_modified(time).unwrap();
    }

    #[test]
    fn only_a_uuid_is_a_name_of_the_application() {
        for name in [
            "views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69",
            "views-4F0C2A5E-6D1B-4C53-9A0E-1F2D3C4B5A69",
            "Views-00000000-0000-0000-0000-000000000000",
        ] {
            assert!(is_views(name), "{name}");
        }
        for name in [
            "views-",
            "views",
            "views-backup",
            "views-old",
            "views-2026-12-30",
            "views-4f0c2a5e",
            "views-4f0c2a5e6d1b4c539a0e1f2d3c4b5a69",
            "views-4f0c2a5e-6d1b-4c53-9a0e",
            "views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a6",
            "views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a690",
            "views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69-old",
            "views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69.bak",
            "views-4f0c2a5e-6d1b-4c539-a0e-1f2d3c4b5a69",
            "views-4f0c2a5g-6d1b-4c53-9a0e-1f2d3c4b5a69",
            // As long as a UUID, but only the UI would take it for one.
            "views-------------------------------------",
            "views_4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69",
            "my-views-4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69",
            "4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69",
            "viewsé4f0c2a5e-6d1b-4c53-9a0e-1f2d3c4b5a69",
        ] {
            assert!(!is_views(name), "{name}");
        }
    }

    #[test]
    fn cleaning_deletes_views_that_no_project_uses() {
        for keep_history in [true, false] {
            let fixture = Fixture::new();
            let (ram, pll) = ("macros/ram", "macros/pll");
            let used @ [lef, gds, lib, source, setting, sibling, legacy, nested] = &[
                views(ram, 1),
                views(ram, 2),
                views(ram, 3),
                views(pll, 4),
                views(pll, 5),
                views(pll, 6),
                views(pll, 7),
                views("chips/a/macros/ram", 8),
            ];
            let unused = [
                views(ram, 9),
                // Used for another macro.
                views(pll, 1),
                views("chips/a/macros/ram", 18),
                views(ram, 10).to_uppercase().replace("MACROS/RAM", ram),
            ];
            // Those that the application did not make, or that are not where it puts them.
            let others = [
                "macros/ram/views-backup".to_string(),
                "macros/ram/views-old".to_string(),
                "macros/ram/views-2026-12-30".to_string(),
                "macros/ram/views-4f0c2a5e".to_string(),
                "macros/ram/views-4f0c2a5e6d1b4c539a0e1f2d3c4b5a69".to_string(),
                format!("{}-old", views(ram, 11)),
                format!("{}.bak", views(ram, 12)),
                "chips/a/macros/ram/views-backup".to_string(),
                views("macros", 13),
                views("macros/ram/data", 14),
                views("ip/macros/ram", 15),
                views(".", 16),
            ];
            import(&fixture, used);
            import(&fixture, &unused);
            import(&fixture, &others);
            let file = views(ram, 17);
            fixture.put(&file, "");
            fixture.put(".openhighway-work/p/a.log", "12345");

            let mut macros = reference("ram", lef);
            macros[0]["gds_path"] = json!(format!("{gds}/ram.gds"));
            macros[0]["lib_path"] = json!(format!("{lib}/ram.lib"));
            let files = json!({
                "macros": macros, "source_files": ["rtl/top.v", format!("{source}/pll.bb.v")],
                "config": { "ADDITIONAL_LEFS": format!("x.lef {setting}/pll.lef") },
            });
            save(&fixture, "p.ohw", "p", files);
            let sibling = reference("pll", sibling);
            save(&fixture, "other.ohw", "q", json!({ "macros": sibling }));
            let legacy = reference("pll", legacy);
            save(&fixture, "legacy.json", "r", json!({ "macros": legacy }));
            let nested = reference("ram", nested);
            save(&fixture, "chips/a/a.ohw", "a", json!({ "macros": nested }));
            fixture.put("package.json", "{");

            let cleaned = clean_work_dir(&fixture.root, "p", keep_history).unwrap();
            assert_eq!(cleaned.removed_bytes, 5 + 3 * unused.len() as u64);
            assert_eq!(left(&fixture, used), *used);
            assert_eq!(left(&fixture, &unused), [""; 0]);
            assert_eq!(left(&fixture, &others), others);
            assert!(fixture.root.join(file).is_file());
            let again = clean_work_dir(&fixture.root, "p", keep_history).unwrap();
            assert_eq!(again.removed_bytes, 0);
        }
    }

    #[test]
    fn nothing_is_unused_if_a_project_cannot_be_read() {
        let fixture = Fixture::new();
        let views = views("macros/ram", 1);
        import(&fixture, &[&views]);
        let clean = |id: &str| {
            clean_work_dir(&fixture.root, id, true).unwrap();
            fixture.root.join(&views).exists()
        };
        // The project that is open is somewhere else, or was never saved.
        assert!(clean("p"));
        save(&fixture, "other.ohw", "q", json!({}));
        assert!(clean("p"));
        save(&fixture, "p.ohw", "p", json!({}));

        let sibling = std::fs::read_to_string(fixture.root.join("other.ohw")).unwrap();
        for (path, text) in [
            ("deep/er/broken.ohw", ""),
            ("broken.ohw", &sibling[..sibling.len() - 9]),
            (
                "broken.OHW",
                "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> theirs\n",
            ),
            ("old.json", "{ \"backend_id\": \"orfs\", "),
        ] {
            fixture.put(path, text);
            assert!(clean("p"), "{path}");
            std::fs::remove_file(fixture.root.join(path)).unwrap();
        }
        #[cfg(unix)]
        for target in ["../outside/secret.txt", "nowhere.ohw"] {
            let link = fixture.root.join("link.ohw");
            std::os::unix::fs::symlink(target, &link).unwrap();
            assert!(clean("p"), "{target}");
            std::fs::remove_file(link).unwrap();
        }
        assert!(!clean("p"));
    }

    /// Whoever has just replaced a macro may clean up before saving the project. Only on systems that can change the
    /// time of a directory like that of a file.
    #[cfg(unix)]
    #[test]
    fn views_of_unsaved_changes_stay() {
        let fixture = Fixture::new();
        let views = [views("macros/ram", 1), views("chip/macros/ram", 1)];
        let clean = |[p, q, r]: [u64; 3], imported: u64| {
            save(&fixture, "p.ohw", "p", json!({}));
            save(&fixture, "sibling.ohw", "q", json!({}));
            save(&fixture, "chip/r.ohw", "r", json!({}));
            import(&fixture, &views);
            for (path, seconds) in [("p.ohw", p), ("sibling.ohw", q), ("chip/r.ohw", r)] {
                written(&fixture, path, seconds);
            }
            for dir in &views {
                written(&fixture, dir, imported);
            }
            clean_work_dir(&fixture.root, "p", true).unwrap();
            left(&fixture, &views)
        };
        assert_eq!(clean([10, 10, 10], 20), views);
        // The project that is cleaned was saved since, but the one next to it was not, and may be open as well.
        assert_eq!(clean([30, 10, 10], 20), views);
        assert_eq!(clean([10, 30, 10], 20), views);
        // Each directory has the views of its own projects.
        assert_eq!(clean([30, 30, 10], 20), views[1..]);
        assert_eq!(clean([10, 30, 30], 20), views[..1]);
        assert_eq!(clean([30, 30, 30], 20), [""; 0]);
        assert_eq!(clean([20, 20, 20], 20), [""; 0]);
    }

    /// A project that was not saved yet keeps its macros in the workspace itself.
    #[cfg(unix)]
    #[test]
    fn views_without_a_project_next_to_them_wait_for_all_projects() {
        let fixture = Fixture::new();
        let views = [views("macros/ram", 1)];
        let clean = |[p, q]: [u64; 2]| {
            save(&fixture, "a/p.ohw", "p", json!({}));
            save(&fixture, "b/q.ohw", "q", json!({}));
            import(&fixture, &views);
            written(&fixture, "a/p.ohw", p);
            written(&fixture, "b/q.ohw", q);
            written(&fixture, &views[0], 20);
            clean_work_dir(&fixture.root, "p", true).unwrap();
            left(&fixture, &views)
        };
        assert_eq!(clean([30, 10]), views);
        assert_eq!(clean([10, 30]), views);
        assert_eq!(clean([30, 30]), [""; 0]);
    }

    #[test]
    fn views_are_found_however_they_are_written() {
        let fixture = Fixture::new();
        let views = views("", 1);
        let id = views.trim_start_matches('/');
        let dir = &format!("chip/macros/ram/{id}");
        let absolute = fixture.root.join(dir).join("ram.lef");
        #[cfg(unix)]
        {
            std::fs::create_dir_all(fixture.root.join("ip")).unwrap();
            let link = fixture.root.join("ip/ram");
            std::os::unix::fs::symlink(format!("../{dir}"), link).unwrap();
        }
        let upper = id.to_uppercase();
        let mut texts = vec![
            format!("{dir}/a.lef"),
            dir.clone(),
            // The workspace was the directory of the project then.
            format!("macros/ram/{id}/a.lef"),
            format!("./chip//macros/ram/./{id}/a.lef"),
            format!(r"chip\macros\ram\{id}\a.lef"),
            format!("Chip/Macros/RAM/{upper}/a.lef"),
            format!("/elsewhere/{dir}/a.lef"),
            format!("b.lef \"{dir}/a.lef\" c.lef"),
            format!("dir::macros/ram/{id}/*.lef"),
            absolute.to_str().unwrap().into(),
        ];
        if cfg!(unix) {
            texts.push("ip/ram/a.lef".into());
        }
        import(&fixture, &[dir]);
        let clean = |setting: Value| {
            save(
                &fixture,
                "p.ohw",
                "p",
                json!({ "config": { "x": setting } }),
            );
            save(&fixture, "chip/q.ohw", "q", json!({}));
            clean_work_dir(&fixture.root, "p", true).unwrap();
            fixture.root.join(dir).exists()
        };
        for text in &texts {
            assert!(clean(json!(text)), "{text}");
            assert!(clean(json!({ text: [1] })), "{text}");
        }
        for text in [
            format!("chip/macros/ram/{id}0/a.lef"),
            format!("chip/macros/ram/{id}.bak/a.lef"),
            format!("chip/macros/ram/my-{id}/a.lef"),
            format!("chip/macros/sram/{id}/a.lef"),
            "chip/macros/ram/a.lef".into(),
            id.into(),
        ] {
            import(&fixture, &[dir]);
            assert!(!clean(json!(text)), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_left_alone() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let (target, link) = (views("ip/ram", 1), views("macros/pll", 1));
        import(&fixture, &[&target, "shared/pll"]);
        std::fs::create_dir_all(fixture.root.join("macros/pll")).unwrap();
        symlink("../ip/ram", fixture.root.join("macros/ram")).unwrap();
        symlink("../../shared/pll", fixture.root.join(&link)).unwrap();
        save(&fixture, "p.ohw", "p", json!({}));
        clean_work_dir(&fixture.root, "p", false).unwrap();
        let all = [&target, "shared/pll", &link, "macros/ram"];
        assert_eq!(left(&fixture, &all), all);
    }
}

use openhighway_core::{CoreError, Result};
use openhighway_workspace::portable_path;
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::SystemTime;

use crate::def::{PlacedDesign, cells_path};
use crate::document::{Format, LayoutDocument};
use crate::overlay::markers_path;

/// Built-in layout for trying out the viewer.
pub const DEMO_DOCUMENT_ID: &str = "demo_soc";

/// Layouts can take gigabytes, so only a few stay loaded.
const OPEN_DOCUMENTS: usize = 3;
const OPEN_DESIGNS: usize = 2;

/// Opens layouts of a workspace by `document_id`: the path of a GDSII, OASIS or DEF file relative
/// to the workspace, or [`DEMO_DOCUMENT_ID`]. Absolute paths of files in the workspace work as well, and the
/// documents have the relative one as their id.
pub struct LayoutStore {
    workspace_root: RwLock<PathBuf>,
    demo: Arc<LayoutDocument>,
    documents: Cache<LayoutDocument>,
    designs: Cache<PlacedDesign>,
}

/// The files that were used last.
struct Cache<T> {
    entries: Mutex<VecDeque<Arc<Entry<T>>>>,
    capacity: usize,
}

struct Entry<T> {
    path: PathBuf,
    /// Locked while loading, so simultaneous requests for a document load it once.
    loaded: Mutex<Option<(FileStamp, Arc<T>)>>,
}

/// Changes when the layout, its markers or its cell sizes are replaced, e.g. by another run.
type FileStamp = [Option<(SystemTime, u64)>; 3];

fn stamp(files: [PathBuf; 3]) -> FileStamp {
    files.map(|file| {
        let metadata = std::fs::metadata(file).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    })
}

impl LayoutStore {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root: RwLock::new(workspace_root),
            demo: Arc::new(LayoutDocument::synthetic_demo()),
            documents: Cache::new(OPEN_DOCUMENTS),
            designs: Cache::new(OPEN_DESIGNS),
        }
    }

    /// Changes the workspace and closes all documents, because ids are relative to it.
    pub fn set_workspace_root(&self, workspace_root: PathBuf) {
        let root = self.workspace_root.write();
        *root.unwrap_or_else(PoisonError::into_inner) = workspace_root;
        lock(&self.documents.entries).clear();
        lock(&self.designs.entries).clear();
    }

    /// Returns the document in its current state, loading it if necessary. Blocking: large files
    /// take several seconds.
    pub fn open(&self, document_id: &str) -> Result<Arc<LayoutDocument>> {
        if document_id == DEMO_DOCUMENT_ID {
            return Ok(Arc::clone(&self.demo));
        }
        let (id, path) = self.locate(
            document_id,
            |_| true,
            ".gds, .oas, .gds.gz, .oas.gz, or .def",
        )?;
        let stamp = stamp([path.clone(), markers_path(&path), cells_path(&path)]);
        let load = || LayoutDocument::open(&id, &path);
        self.documents.get(&path, stamp, load)
    }

    /// The names, positions and connections in a DEF, given like a document. Blocking, too.
    pub fn design(&self, document_id: &str) -> Result<Arc<PlacedDesign>> {
        let (_, path) = self.locate(document_id, |format| format == Format::Def, ".def")?;
        let stamp = stamp([path.clone(), PathBuf::new(), cells_path(&path)]);
        let load = || PlacedDesign::open(&path);
        self.designs.get(&path, stamp, load)
    }

    /// The path of a document that exists, relative to the workspace and as it is. `extensions` is what the
    /// message calls the usable files.
    fn locate(
        &self,
        document_id: &str,
        is_usable: impl FnOnce(Format) -> bool,
        extensions: &str,
    ) -> Result<(String, PathBuf)> {
        let root = self.workspace_root.read();
        let root = root.unwrap_or_else(PoisonError::into_inner).clone();
        let given = Path::new(document_id);
        let relative = match given.is_absolute() {
            true => relative_to(&root, given).map(|path| portable_path(&path)),
            false => is_below(given).then(|| document_id.to_string()),
        };
        let relative = relative.filter(|_| Format::of(given).is_some_and(is_usable));
        let relative = relative.ok_or_else(|| {
            CoreError::Config(format!(
                "'{document_id}' is not a {extensions} file inside the workspace"
            ))
        })?;
        let path = root.join(&relative);
        if !path.exists() {
            return Err(CoreError::NotFound(format!("layout '{document_id}'")));
        }
        Ok((relative, path))
    }
}

/// Whether a relative path stays in its directory.
fn is_below(relative: &Path) -> bool {
    relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Makes an absolute path relative to the workspace, which it may name in another way: with symlinks, in other
/// letters on systems that do not care, or like `\\?\C:\` on Windows. None if it leads somewhere else.
fn relative_to(root: &Path, path: &Path) -> Option<PathBuf> {
    let below = |path: &Path, root: &Path| {
        let relative = path.strip_prefix(root).ok()?;
        is_below(relative).then(|| relative.to_path_buf())
    };
    below(path, root).or_else(|| {
        // Only files that exist have a real path.
        below(&path.canonicalize().ok()?, &root.canonicalize().ok()?)
    })
}

impl<T> Cache<T> {
    fn new(capacity: usize) -> Self {
        Self {
            entries: Mutex::default(),
            capacity,
        }
    }

    fn get(
        &self,
        path: &Path,
        stamp: FileStamp,
        load: impl FnOnce() -> Result<T>,
    ) -> Result<Arc<T>> {
        let entry = self.entry(path);
        let mut loaded = lock(&entry.loaded);
        if let Some((_, value)) = loaded.as_ref().filter(|(s, _)| *s == stamp) {
            return Ok(Arc::clone(value));
        }
        // Free the outdated version first; both might not fit into memory.
        *loaded = None;
        let value = Arc::new(load()?);
        *loaded = Some((stamp, Arc::clone(&value)));
        Ok(value)
    }

    fn entry(&self, path: &Path) -> Arc<Entry<T>> {
        let mut entries = lock(&self.entries);
        let entry = match entries
            .iter()
            .position(|e| e.path.as_os_str() == path.as_os_str())
        {
            Some(i) => entries.remove(i).expect("position is valid"),
            None => {
                if entries.len() == self.capacity {
                    entries.pop_front();
                }
                Arc::new(Entry {
                    path: path.into(),
                    loaded: Mutex::default(),
                })
            }
        };
        entries.push_back(Arc::clone(&entry));
        entry
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gds::tests::Writer;

    #[test]
    fn absolute_paths_are_those_of_the_workspace() {
        let name = format!("openhighway-store-absolute-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let dir = base.join("workspace");
        std::fs::create_dir_all(dir.join("outputs/run 1")).unwrap();
        std::fs::create_dir_all(base.join("workspace-2")).unwrap();
        let mut w = Writer::new();
        w.cell("TOP", |w| w.rect(68, [0, 0, 1000, 1000]));
        std::fs::write(dir.join("outputs/run 1/chip.gds"), w.finish()).unwrap();
        std::fs::write(base.join("workspace-2/chip.gds"), w.finish()).unwrap();

        let store = LayoutStore::new(dir.clone());
        let id = "outputs/run 1/chip.gds";
        let first = store.open(id).unwrap();
        let real = dir.canonicalize().unwrap();
        for path in [dir.join(id), real.join(id)] {
            let opened = store.open(path.to_str().unwrap()).unwrap();
            assert_eq!(opened.id, id, "{path:?}");
            assert!(Arc::ptr_eq(&first, &opened), "{path:?}");
        }
        // Also through a link to the workspace, or if that is one.
        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            let through_link = link.join(id);
            assert_eq!(store.open(through_link.to_str().unwrap()).unwrap().id, id);
            let linked = LayoutStore::new(link);
            assert_eq!(linked.open(dir.join(id).to_str().unwrap()).unwrap().id, id);
        }
        for path in [
            base.join("workspace-2/chip.gds"),
            dir.join("../workspace-2/chip.gds"),
        ] {
            let error = store.open(path.to_str().unwrap()).unwrap_err();
            assert!(matches!(error, CoreError::Config(_)), "{path:?}: {error}");
        }
        let missing = store.open(dir.join("no.gds").to_str().unwrap());
        assert!(matches!(missing, Err(CoreError::NotFound(_))));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn opens_reloads_and_rejects_documents() {
        let dir = std::env::temp_dir().join(format!("openhighway-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = LayoutStore::new(dir.clone());
        assert_eq!(store.open(DEMO_DOCUMENT_ID).unwrap().id, DEMO_DOCUMENT_ID);

        let write = |size: i32| {
            let mut w = Writer::new();
            w.cell("TOP", |w| w.rect(68, [0, 0, size, 1000]));
            std::fs::write(dir.join("chip.gds"), w.finish()).unwrap();
        };
        write(1000);
        let first = store.open("chip.gds").unwrap();
        assert_eq!(first.bounds_um, [0.0, 0.0, 1.0, 1.0]);
        assert!(Arc::ptr_eq(&first, &store.open("chip.gds").unwrap()));

        let marker = r#"[{"id":"drc-1","kind":"drc_violation","label":"x","bounds_um":[0,0,1,1],"details":null}]"#;
        std::fs::write(dir.join("chip.gds.markers.json"), marker).unwrap();
        assert_eq!(store.open("chip.gds").unwrap().overlays.len(), 1);

        assert!(matches!(
            store.open("nope.gds"),
            Err(CoreError::NotFound(_))
        ));
        let outside = std::env::temp_dir().join("chip.gds");
        for id in [
            "../chip.gds",
            "/etc/passwd",
            "chip.gds.markers.json",
            "",
            outside.to_str().unwrap(),
        ] {
            assert!(matches!(store.open(id), Err(CoreError::Config(_))), "{id}");
        }
        let error = store.open("chip.lef").unwrap_err().to_string();
        assert!(
            error.contains(".gds, .oas, .gds.gz, .oas.gz, or .def"),
            "{error}"
        );
        assert!(matches!(
            store.design("chip.gds"),
            Err(CoreError::Config(_))
        ));

        let mut oasis = crate::oasis::tests::Writer::new();
        oasis.cell("TOP").rect(68, [0, 0, 3000, 2000]);
        std::fs::write(dir.join("chip.OAS"), oasis.finish()).unwrap();
        std::fs::copy(dir.join("chip.OAS"), dir.join("chip.oasis")).unwrap();
        std::fs::copy(dir.join("chip.gds"), dir.join("chip.gdsii")).unwrap();
        // As KLayout writes them. Some tools compress without telling it in the name.
        for (from, to) in [
            ("chip.gds", "small.gds.gz"),
            ("chip.gds", "renamed.gds"),
            ("chip.OAS", "small.oas.GZ"),
        ] {
            let content = std::fs::read(dir.join(from)).unwrap();
            let mut gzip = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            std::io::Write::write_all(&mut gzip, &content).unwrap();
            std::fs::write(dir.join(to), gzip.finish().unwrap()).unwrap();
        }
        for id in ["chip.def.gz", "chip.gz"] {
            assert!(matches!(store.open(id), Err(CoreError::Config(_))), "{id}");
        }
        for (id, format, width) in [
            ("small.gds.gz", "gds", 1.0),
            ("renamed.gds", "gds", 1.0),
            ("small.oas.GZ", "oasis", 3.0),
            ("chip.OAS", "oasis", 3.0),
            ("chip.oasis", "oasis", 3.0),
            ("chip.gdsii", "gds", 1.0),
        ] {
            let document = store.open(id).unwrap();
            assert_eq!(document.info().format.as_deref(), Some(format), "{id}");
            assert_eq!(document.bounds_um[2], width, "{id}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

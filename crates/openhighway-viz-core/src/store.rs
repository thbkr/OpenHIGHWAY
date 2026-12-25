use openhighway_core::{CoreError, Result};
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::SystemTime;

use crate::def::{PlacedDesign, cells_path};
use crate::document::{LayoutDocument, is_def};
use crate::overlay::markers_path;

/// Built-in layout for trying out the viewer.
pub const DEMO_DOCUMENT_ID: &str = "demo_soc";

/// Layouts can take gigabytes, so only a few stay loaded.
const OPEN_DOCUMENTS: usize = 3;
const OPEN_DESIGNS: usize = 2;

/// Opens layouts of a workspace by `document_id`: the path of a GDSII or DEF file relative to
/// the workspace, or [`DEMO_DOCUMENT_ID`].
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
        let path = self.path(document_id, |path| {
            let is_gds = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("gds"));
            is_gds || is_def(path)
        })?;
        let stamp = stamp([path.clone(), markers_path(&path), cells_path(&path)]);
        let load = || LayoutDocument::open(document_id, &path);
        self.documents.get(&path, stamp, load)
    }

    /// The names, positions and connections in a DEF, given like a document. Blocking, too.
    pub fn design(&self, document_id: &str) -> Result<Arc<PlacedDesign>> {
        let path = self.path(document_id, is_def)?;
        let stamp = stamp([path.clone(), PathBuf::new(), cells_path(&path)]);
        let load = || PlacedDesign::open(&path);
        self.designs.get(&path, stamp, load)
    }

    /// Location of a document that exists.
    fn path(&self, document_id: &str, is_known: impl Fn(&Path) -> bool) -> Result<PathBuf> {
        let relative = Path::new(document_id);
        let inside = relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside || !is_known(relative) {
            return Err(CoreError::Config(format!(
                "'{document_id}' is not a .gds or .def file inside the workspace"
            )));
        }
        let root = self.workspace_root.read();
        let path = root.unwrap_or_else(PoisonError::into_inner).join(relative);
        if !path.exists() {
            return Err(CoreError::NotFound(format!("layout '{document_id}'")));
        }
        Ok(path)
    }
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
        for id in ["../chip.gds", "/etc/passwd", "chip.gds.markers.json", ""] {
            assert!(matches!(store.open(id), Err(CoreError::Config(_))), "{id}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

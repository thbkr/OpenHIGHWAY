use openhighway_core::{CoreError, Result};
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::SystemTime;

use crate::def::cells_path;
use crate::document::{LayoutDocument, is_def};
use crate::overlay::markers_path;

/// Built-in layout for trying out the viewer.
pub const DEMO_DOCUMENT_ID: &str = "demo_soc";

/// Layouts can take gigabytes, so only a few stay loaded.
const OPEN_DOCUMENTS: usize = 3;

/// Opens layouts of a workspace by `document_id`: the path of a GDSII or DEF file relative to
/// the workspace, or [`DEMO_DOCUMENT_ID`].
pub struct LayoutStore {
    workspace_root: RwLock<PathBuf>,
    demo: Arc<LayoutDocument>,
    documents: Mutex<VecDeque<Arc<Entry>>>,
}

struct Entry {
    path: PathBuf,
    /// Locked while loading, so simultaneous requests for a document load it once.
    loaded: Mutex<Option<(FileStamp, Arc<LayoutDocument>)>>,
}

/// Changes when the layout, its markers or its cell sizes are replaced, e.g. by another run.
type FileStamp = [Option<(SystemTime, u64)>; 3];

impl LayoutStore {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root: RwLock::new(workspace_root),
            demo: Arc::new(LayoutDocument::synthetic_demo()),
            documents: Mutex::default(),
        }
    }

    /// Changes the workspace and closes all documents, because ids are relative to it.
    pub fn set_workspace_root(&self, workspace_root: PathBuf) {
        let root = self.workspace_root.write();
        *root.unwrap_or_else(PoisonError::into_inner) = workspace_root;
        lock(&self.documents).clear();
    }

    /// Returns the document in its current state, loading it if necessary. Blocking: large files
    /// take several seconds.
    pub fn open(&self, document_id: &str) -> Result<Arc<LayoutDocument>> {
        if document_id == DEMO_DOCUMENT_ID {
            return Ok(Arc::clone(&self.demo));
        }
        let relative = Path::new(document_id);
        let inside = relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        let is_gds = relative
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gds"));
        if !inside || !(is_gds || is_def(relative)) {
            return Err(CoreError::Config(format!(
                "'{document_id}' is not a .gds or .def file inside the workspace"
            )));
        }
        let root = self.workspace_root.read();
        let path = root.unwrap_or_else(PoisonError::into_inner).join(relative);
        let stamp = [path.clone(), markers_path(&path), cells_path(&path)].map(|p| {
            let metadata = std::fs::metadata(p).ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        });
        if stamp[0].is_none() {
            return Err(CoreError::NotFound(format!("layout '{document_id}'")));
        }

        let entry = self.entry(&path);
        let mut loaded = lock(&entry.loaded);
        if let Some((_, document)) = loaded.as_ref().filter(|(s, _)| *s == stamp) {
            return Ok(Arc::clone(document));
        }
        // Free the outdated version first; both might not fit into memory.
        *loaded = None;
        let document = Arc::new(LayoutDocument::open(document_id, &path)?);
        *loaded = Some((stamp, Arc::clone(&document)));
        Ok(document)
    }

    fn entry(&self, path: &Path) -> Arc<Entry> {
        let mut documents = lock(&self.documents);
        let entry = match documents
            .iter()
            .position(|e| e.path.as_os_str() == path.as_os_str())
        {
            Some(i) => documents.remove(i).expect("position is valid"),
            None => {
                if documents.len() == OPEN_DOCUMENTS {
                    documents.pop_front();
                }
                Arc::new(Entry {
                    path: path.into(),
                    loaded: Mutex::default(),
                })
            }
        };
        documents.push_back(Arc::clone(&entry));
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

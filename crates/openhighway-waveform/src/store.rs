use openhighway_core::{
    CoreError, DEMO_WAVEFORM_ID, Result, WaveformArtifact, WaveformEdgeRequest,
    WaveformEdgeResponse, WaveformInfo, WaveformQueryRequest, WaveformQueryResponse,
};
use openhighway_workspace::Workspace;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use crate::discover::discover_waveforms;
use crate::document::{Document, format_of, lock};

/// Waveforms can take gigabytes, so only a few stay loaded.
const OPEN_DOCUMENTS: usize = 4;

static DEMO: LazyLock<Arc<Document>> = LazyLock::new(|| Arc::new(Document::demo()));

/// Opens waveforms of a workspace by `document_id`: the path of a `.vcd`, `.fst`, `.raw` or `.csv`
/// file relative to the workspace, or [`DEMO_WAVEFORM_ID`].
///
/// All methods block. Loading large files takes several seconds.
pub struct WaveformStore {
    workspace_root: RwLock<PathBuf>,
    documents: Mutex<VecDeque<Arc<Entry>>>,
}

struct Entry {
    path: PathBuf,
    /// Locked while loading, so simultaneous requests for a document load it once.
    loaded: Mutex<Option<(FileStamp, Arc<Document>)>>,
}

/// Changes when the file is replaced, e.g. by another simulation.
type FileStamp = (Option<SystemTime>, u64);

impl WaveformStore {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self {
            workspace_root: RwLock::new(workspace_root),
            documents: Mutex::default(),
        }
    }

    fn workspace_root(&self) -> PathBuf {
        let root = self.workspace_root.read();
        root.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the workspace and closes all documents.
    pub fn set_workspace_root(&self, workspace_root: PathBuf) {
        let root = self.workspace_root.write();
        *root.unwrap_or_else(PoisonError::into_inner) = workspace_root;
        lock(&self.documents).clear();
    }

    /// Waveform files of a project and in the workspace, latest first.
    pub fn list(&self, project_id: &str) -> Result<Vec<WaveformArtifact>> {
        discover_waveforms(&self.workspace_root(), project_id)
    }

    /// Signals and bounds of a waveform.
    pub fn describe(&self, document_id: &str) -> Result<WaveformInfo> {
        Ok(self.open(document_id)?.info().clone())
    }

    /// The requested signals in the visible range, reduced to at most `max_buckets` items each.
    pub fn query(&self, req: &WaveformQueryRequest) -> Result<WaveformQueryResponse> {
        self.open(&req.document_id)?.query(req)
    }

    /// The closest transition of a signal before or after a position, wherever it is.
    pub fn find_edge(&self, req: &WaveformEdgeRequest) -> Result<WaveformEdgeResponse> {
        self.open(&req.document_id)?.edge(req)
    }

    /// Returns the document in its current state, loading it if necessary.
    fn open(&self, document_id: &str) -> Result<Arc<Document>> {
        if document_id == DEMO_WAVEFORM_ID {
            return Ok(Arc::clone(&DEMO));
        }
        let format = format_of(Path::new(document_id)).ok_or_else(|| {
            CoreError::Config(format!(
                "'{document_id}' is not a .vcd, .fst, .raw or .csv file"
            ))
        })?;
        let path = Workspace::open(&self.workspace_root())?.locate(document_id)?;
        let metadata = std::fs::metadata(&path)?;
        // Reading a pipe or device could block forever.
        if !metadata.is_file() {
            return Err(CoreError::Config(format!("'{document_id}' is not a file")));
        }
        let stamp = (metadata.modified().ok(), metadata.len());

        let entry = self.entry(path);
        let mut loaded = lock(&entry.loaded);
        if let Some((_, document)) = loaded.as_ref().filter(|(s, _)| *s == stamp) {
            return Ok(Arc::clone(document));
        }
        // Free the outdated version first; both might not fit into memory.
        *loaded = None;
        let document = Arc::new(Document::open(document_id, &entry.path, format)?);
        *loaded = Some((stamp, Arc::clone(&document)));
        Ok(document)
    }

    fn entry(&self, path: PathBuf) -> Arc<Entry> {
        let mut documents = lock(&self.documents);
        let entry = match documents.iter().position(|e| e.path == path) {
            Some(i) => documents.remove(i).expect("position is valid"),
            None => {
                if documents.len() == OPEN_DOCUMENTS {
                    documents.pop_front();
                }
                Arc::new(Entry {
                    path,
                    loaded: Mutex::default(),
                })
            }
        };
        documents.push_back(Arc::clone(&entry));
        entry
    }
}

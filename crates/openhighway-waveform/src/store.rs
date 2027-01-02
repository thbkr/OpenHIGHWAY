use openhighway_core::{
    CoreError, DEMO_WAVEFORM_ID, Result, WaveformArtifact, WaveformEdgeRequest,
    WaveformEdgeResponse, WaveformInfo, WaveformOverlayRequest, WaveformOverlayResponse,
    WaveformQueryRequest, WaveformQueryResponse,
};
use openhighway_workspace::Workspace;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use crate::discover::discover_waveforms;
use crate::document::{Document, format_of, lock};
use crate::overlay::overlay;

/// Waveforms can take gigabytes, so only a few of the large ones stay loaded.
const OPEN_DOCUMENTS: usize = 4;
/// Files of the corners of a circuit are looked at together, and would be loaded again and again. As
/// many stay loaded as have this size altogether, ...
const SMALL_BYTES: u64 = 256 << 20;
/// ... but not more than this.
const MAX_OPEN_DOCUMENTS: usize = 256;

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
    /// Size of the file when it was opened last.
    bytes: AtomicU64,
    /// Locked while loading, so simultaneous requests for a document load it once.
    loaded: Mutex<Option<(FileStamp, Arc<Document>)>>,
}

impl Entry {
    fn size(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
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

    /// The requested signals in the visible range, reduced to at most `max_buckets` items each. Their values at
    /// the cursors are exact, whatever the view shows.
    pub fn query(&self, req: &WaveformQueryRequest) -> Result<WaveformQueryResponse> {
        self.open(&req.document_id)?.query(req)
    }

    /// Analog signals of several files on common axes, each reduced like by [`Self::query`]. Gains in
    /// decibel come with the stability that they show if the file also has the phase.
    pub fn overlay(&self, req: &WaveformOverlayRequest) -> Result<WaveformOverlayResponse> {
        overlay(self, req)
    }

    /// The closest transition of a signal before or after a position, wherever it is.
    pub fn find_edge(&self, req: &WaveformEdgeRequest) -> Result<WaveformEdgeResponse> {
        self.open(&req.document_id)?.edge(req)
    }

    /// Returns the document in its current state, loading it if necessary.
    pub(crate) fn open(&self, document_id: &str) -> Result<Arc<Document>> {
        if document_id == DEMO_WAVEFORM_ID {
            return Ok(Arc::clone(&DEMO));
        }
        let format = format_of(Path::new(document_id)).ok_or_else(|| {
            CoreError::Config(format!(
                "'{document_id}' is not a .vcd, .fst, .raw or .csv file"
            ))
        })?;
        let workspace = Workspace::open(&self.workspace_root())?;
        let path = workspace.locate(document_id)?;
        let metadata = std::fs::metadata(&path)?;
        // Reading a pipe or device could block forever.
        if !metadata.is_file() {
            return Err(CoreError::Config(format!("'{document_id}' is not a file")));
        }
        let stamp = (metadata.modified().ok(), metadata.len());

        let entry = self.entry(path, metadata.len());
        let mut loaded = lock(&entry.loaded);
        if let Some((_, document)) = loaded.as_ref().filter(|(s, _)| *s == stamp) {
            return Ok(Arc::clone(document));
        }
        // Free the outdated version first; both might not fit into memory.
        *loaded = None;
        let document = Arc::new(Document::open(
            &workspace,
            document_id,
            &entry.path,
            format,
        )?);
        *loaded = Some((stamp, Arc::clone(&document)));
        Ok(document)
    }

    fn entry(&self, path: PathBuf, bytes: u64) -> Arc<Entry> {
        let mut documents = lock(&self.documents);
        let entry = match documents.iter().position(|e| e.path == path) {
            Some(i) => documents.remove(i).expect("position is valid"),
            None => Arc::new(Entry {
                path,
                bytes: AtomicU64::default(),
                loaded: Mutex::default(),
            }),
        };
        entry.bytes.store(bytes, Ordering::Relaxed);
        documents.push_back(Arc::clone(&entry));
        let mut total: u64 = documents.iter().map(|e| e.size()).sum();
        while documents.len() > OPEN_DOCUMENTS
            && (total > SMALL_BYTES || documents.len() > MAX_OPEN_DOCUMENTS)
        {
            total -= documents.pop_front().map_or(0, |e| e.size());
        }
        entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_documents_stay_loaded_together() {
        let store = WaveformStore::new(".".into());
        let open = |count: usize, bytes: u64| {
            for i in 0..count {
                store.entry(format!("{bytes}/{i}.raw").into(), bytes);
            }
            lock(&store.documents).len()
        };
        assert_eq!(open(40, 1 << 20), 40);
        assert_eq!(open(3, 1 << 30), OPEN_DOCUMENTS);
        assert_eq!(open(MAX_OPEN_DOCUMENTS + 9, 1), MAX_OPEN_DOCUMENTS);
    }
}

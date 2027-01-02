//! Writes the .zip file of a package, with the checksums of everything in it.

use chrono::{DateTime, Local, NaiveDateTime, Utc};
use openhighway_core::{CoreError, Result, TapeoutArtifactEntry};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, Write};
use tokio_util::sync::CancellationToken;
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Files from this size on get the headers that zip has for large ones. Some old tools cannot read those.
const LARGE_BYTES: u64 = 1 << 31;

/// Files that belong together, as the user interface shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Category {
    Gds,
    Lef,
    Netlist,
    Parasitics,
    Report,
    Manifest,
    Source,
}

impl Category {
    fn name(self) -> &'static str {
        match self {
            Self::Gds => "gds",
            Self::Lef => "lef",
            Self::Netlist => "netlist",
            Self::Parasitics => "parasitics",
            Self::Report => "report",
            Self::Manifest => "manifest",
            Self::Source => "source",
        }
    }
}

pub(super) struct Archive<'a> {
    zip: ZipWriter<&'a mut File>,
    entries: Vec<TapeoutArtifactEntry>,
    cancel: &'a CancellationToken,
}

impl<'a> Archive<'a> {
    pub(super) fn new(file: &'a mut File, cancel: &'a CancellationToken) -> Self {
        Self {
            zip: ZipWriter::new(file),
            entries: vec![],
            cancel,
        }
    }

    pub(super) fn entries(&self) -> &[TapeoutArtifactEntry] {
        &self.entries
    }

    /// Adds a file of the workspace.
    pub(super) fn add_file(&mut self, category: Category, path: String, file: File) -> Result<()> {
        let metadata = file.metadata()?;
        let modified = metadata.modified().map_or_else(|_| Utc::now(), Into::into);
        self.add(category, path, file, metadata.len(), modified)
    }

    pub(super) fn add_text(&mut self, category: Category, path: &str, text: &str) -> Result<()> {
        let (bytes, size) = (text.as_bytes(), text.len() as u64);
        self.add(category, path.into(), bytes, size, Utc::now())
    }

    fn add(
        &mut self,
        category: Category,
        path: String,
        mut content: impl Read,
        size: u64,
        modified: DateTime<Utc>,
    ) -> Result<()> {
        let local: NaiveDateTime = modified.with_timezone(&Local).naive_local();
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644)
            // Zip knows no years before 1980.
            .last_modified_time(local.try_into().unwrap_or_default())
            .large_file(size >= LARGE_BYTES);
        self.zip
            .start_file(path.as_str(), options)
            .map_err(failed)?;
        let mut hash = Sha256::new();
        let zip = &mut self.zip;
        let size_bytes = copy(&mut content, self.cancel, |chunk| {
            hash.update(chunk);
            zip.write_all(chunk)
        })?;
        self.entries.push(TapeoutArtifactEntry {
            category: category.name().into(),
            archive_path: path,
            size_bytes,
            sha256: format!("{:x}", hash.finalize()),
        });
        Ok(())
    }

    /// Adds the list that `sha256sum -c` reads, and ends the archive. Returns what is in it, its size
    /// and its own checksum.
    pub(super) fn finish(mut self) -> Result<(Vec<TapeoutArtifactEntry>, u64, String)> {
        let lines = self.entries.iter();
        let lines = lines.map(|entry| format!("{}  {}\n", entry.sha256, entry.archive_path));
        let sums: String = lines.collect();
        self.add_text(Category::Manifest, "SHA256SUMS.txt", &sums)?;
        let file = self.zip.finish().map_err(failed)?;
        // The headers were completed after the content, so it can only be read now.
        file.rewind()?;
        let mut hash = Sha256::new();
        let size = copy(file, self.cancel, |chunk| {
            hash.update(chunk);
            Ok(())
        })?;
        Ok((self.entries, size, format!("{:x}", hash.finalize())))
    }
}

/// Passes everything on in pieces. Returns the size.
fn copy(
    content: &mut impl Read,
    cancel: &CancellationToken,
    mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<u64> {
    let mut buffer = vec![0; 256 * 1024];
    let mut size = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        match content.read(&mut buffer) {
            Ok(0) => return Ok(size),
            Ok(read) => {
                write(&buffer[..read])?;
                size += read as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}

fn failed(e: ZipError) -> CoreError {
    match e {
        ZipError::Io(e) => CoreError::Io(e),
        e => CoreError::Runtime(format!("the package cannot be written: {e}")),
    }
}

//! Reads `.f` files: source files and options for simulators and synthesis tools.

use openhighway_core::{CoreError, ImportFilelistRequest, ImportFilelistResponse, Result};
use openhighway_workspace::Workspace;

/// Lists that include each other are found by name. This is for everything else.
const MAX_NESTED: usize = 200;

/// Sources, include directories and macros of a list, with all paths relative to the workspace.
///
/// Files are looked for next to the list, then in the workspace itself. What is not found or not
/// understood is reported as a warning. Paths that leave the workspace are an error.
pub fn import_filelist(
    workspace: &Workspace,
    request: &ImportFilelistRequest,
) -> Result<ImportFilelistResponse> {
    let path = workspace.relative_path(request.path.trim())?;
    if path.is_empty() {
        return Err(CoreError::Config(
            "the path of a filelist is required".into(),
        ));
    }
    let mut import = Import::new(workspace, &path);
    import.read(&path)?;
    if import.response.source_files.is_empty() {
        import.warn(format!("'{path}' lists no source files"));
    }
    Ok(import.response)
}

/// A file that a list names.
pub(crate) struct Listed {
    /// Relative to the workspace, or else as it is in the list.
    pub(crate) name: String,
    pub(crate) path: String,
}

/// The sources and further lists that a list and those in it name, whether they exist or not. Unlike
/// [`import_filelist`], this goes on after everything that it cannot use, such as paths that leave the workspace.
/// Those with environment variables are left out.
pub(crate) fn listed_files(workspace: &Workspace, path: &str) -> Vec<Listed> {
    let mut import = Import {
        listed: Some(vec![]),
        ..Import::new(workspace, path)
    };
    // What was found before an error is still good.
    let _ = import.read(path);
    import.listed.unwrap_or_default()
}

struct Import<'w> {
    workspace: &'w Workspace,
    response: ImportFilelistResponse,
    /// Directory of the first list.
    root: String,
    /// Lists that are being read, each one named by the one before.
    active: Vec<String>,
    count: usize,
    /// None if the list is imported, where the first error counts.
    listed: Option<Vec<Listed>>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn push_new(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

impl<'w> Import<'w> {
    fn new(workspace: &'w Workspace, path: &str) -> Self {
        Self {
            workspace,
            response: ImportFilelistResponse::default(),
            root: parent(path).into(),
            active: vec![],
            count: 0,
            listed: None,
        }
    }

    fn warn(&mut self, warning: String) {
        push_new(&mut self.response.warnings, warning);
    }

    fn read(&mut self, path: &str) -> Result<()> {
        if self.active.iter().any(|p| p == path) {
            self.warn(format!("'{path}' includes itself, which is ignored"));
            return Ok(());
        }
        self.count += 1;
        if self.count > MAX_NESTED {
            return Err(CoreError::Config(format!(
                "more than {MAX_NESTED} nested filelists"
            )));
        }
        let text = decoded(&self.workspace.read_raw(path)?);
        self.active.push(path.into());
        let dir = parent(path).to_string();
        let mut words = words(&text).into_iter();
        while let Some(word) = words.next() {
            self.word(&word, &mut words, &dir)?;
        }
        self.active.pop();
        Ok(())
    }

    fn word(
        &mut self,
        word: &str,
        rest: &mut impl Iterator<Item = String>,
        dir: &str,
    ) -> Result<()> {
        if let Some(option) = word.strip_prefix('+') {
            let (name, values) = option.split_once('+').unwrap_or((option, ""));
            let values = values.split('+').filter(|v| !v.is_empty());
            match name {
                "incdir" => {
                    for value in values {
                        self.include_dir(value, dir)?;
                    }
                }
                "define" => values.for_each(|v| self.define(v)),
                _ => self.warn(format!("'{word}' is ignored")),
            }
            return Ok(());
        }
        // `-I dir` and `-Idir` are both usual.
        let mut value = |option: &str| -> Option<Option<String>> {
            let value = word.strip_prefix(option)?;
            Some(match value {
                "" => rest.next(),
                value => Some(value.to_string()),
            })
        };
        if let Some(value) = value("-D") {
            value.iter().for_each(|v| self.define(v));
        } else if let Some(value) = value("-I") {
            value.iter().try_for_each(|v| self.include_dir(v, dir))?;
        } else if ["-incdir", "-f", "-F", "-file", "-v"].contains(&word) {
            let Some(value) = rest.next() else {
                self.warn(format!("'{word}' at the end of a list needs a value"));
                return Ok(());
            };
            match word {
                "-incdir" => self.include_dir(&value, dir)?,
                // A library file. The flows have no other place for it.
                "-v" => self.source(&value, dir)?,
                _ => {
                    if let Some((path, exists)) = self.file(&value, dir)? {
                        if exists {
                            let read = self.read(&path);
                            read.or_else(|e| self.unless_imported(e))?;
                        } else {
                            self.warn(format!("filelist '{path}' does not exist"));
                        }
                    }
                }
            }
        } else if word.starts_with('-') {
            if ["-y", "-top", "-timescale", "-work", "-l", "-o", "-L"].contains(&word) {
                let value = rest.next().unwrap_or_default();
                self.warn(format!("'{word} {value}' is ignored"));
            } else {
                self.warn(format!("'{word}' is ignored"));
            }
        } else {
            self.source(word, dir)?;
        }
        Ok(())
    }

    fn define(&mut self, define: &str) {
        push_new(&mut self.response.defines, define.into());
    }

    fn source(&mut self, path: &str, dir: &str) -> Result<()> {
        if let Some((path, exists)) = self.file(path, dir)? {
            if !exists {
                self.warn(format!("'{path}' does not exist"));
            }
            push_new(&mut self.response.source_files, path);
        }
        Ok(())
    }

    /// Errors only matter to an import.
    fn unless_imported<T: Default>(&self, e: CoreError) -> Result<T> {
        match self.listed {
            Some(_) => Ok(T::default()),
            None => Err(e),
        }
    }

    /// Like [`Self::resolve`], for something that has to be a file.
    fn file(&mut self, path: &str, dir: &str) -> Result<Option<(String, bool)>> {
        let found = self.resolve(path, dir);
        if let Some(listed) = &mut self.listed {
            let file = match &found {
                Ok(Some((path, _))) => Some(Listed {
                    name: path.clone(),
                    path: path.clone(),
                }),
                // It is not known what the name means.
                Ok(None) => None,
                Err(_) => {
                    let place = self.workspace.root().join(dir);
                    let place = place.join(path.replace('\\', "/"));
                    Some(Listed {
                        name: path.into(),
                        path: place.to_string_lossy().into_owned(),
                    })
                }
            };
            let is_new = |file: &Listed| !listed.iter().any(|known| known.path == file.path);
            let file = file.filter(is_new);
            listed.extend(file);
        }
        found.or_else(|e| self.unless_imported(e))
    }

    fn include_dir(&mut self, path: &str, dir: &str) -> Result<()> {
        let found = self.resolve(path, dir);
        if let Some((path, exists)) = found.or_else(|e| self.unless_imported(e))? {
            if !exists {
                self.warn(format!("include directory '{path}' does not exist"));
            }
            // As in the settings of the flows.
            let path = if path.is_empty() { ".".into() } else { path };
            push_new(&mut self.response.include_dirs, path);
        }
        Ok(())
    }

    /// Path relative to the workspace, and whether there is something. None if it cannot be told.
    fn resolve(&mut self, path: &str, dir: &str) -> Result<Option<(String, bool)>> {
        if path.contains('$') {
            self.warn(format!(
                "'{path}' is ignored, because environment variables are not known here"
            ));
            return Ok(None);
        }
        let path = path.replace('\\', "/");
        let outside = || CoreError::Config(format!("'{path}' is outside of the workspace"));
        let is_absolute = std::path::Path::new(&path).has_root();
        // `C:/rtl/top.sv` is a plain name on other systems.
        if path.get(1..2) == Some(":") && !is_absolute {
            return Err(outside());
        }
        if is_absolute {
            let path = self.workspace.relative_path(&path).map_err(|_| outside())?;
            let exists = self.exists(&path)?;
            return Ok(Some((path, exists)));
        }
        let mut first = None;
        for base in [dir, &self.root.clone(), ""] {
            let Some(candidate) = normalize(base, &path) else {
                continue;
            };
            if self.exists(&candidate)? {
                return Ok(Some((candidate, true)));
            }
            first = first.or(Some(candidate));
        }
        first.map(|path| Some((path, false))).ok_or_else(outside)
    }

    /// Fails for links that lead out of the workspace.
    fn exists(&self, path: &str) -> Result<bool> {
        if path.is_empty() {
            return Ok(true);
        }
        match self.workspace.locate(path) {
            Ok(_) => Ok(true),
            Err(CoreError::NotFound(_) | CoreError::Config(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// Resolves `.` and `..`. None if the path leaves the workspace.
fn normalize(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Text of a list without its byte order mark, which also tells the encoding. Windows PowerShell 5.1 writes UTF-16
/// where the output of a command is redirected to a file.
fn decoded(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]]));
        String::from_utf16_lossy(&units.collect::<Vec<u16>>())
    };
    match bytes {
        [0xFF, 0xFE, text @ ..] => utf16(text, u16::from_le_bytes),
        [0xFE, 0xFF, text @ ..] => utf16(text, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, text @ ..] | text => String::from_utf8_lossy(text).into_owned(),
    }
}

/// Words of a list without comments. Spaces may be quoted.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return words;
        }
        if rest.starts_with("//") || rest.starts_with('#') {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
        } else if rest.starts_with("/*") {
            rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
        } else if rest.starts_with('\\') && rest[1..].starts_with(['\n', '\r']) {
            rest = &rest[1..];
        } else {
            let mut word = String::new();
            let mut quote = None;
            let mut end = rest.len();
            for (i, c) in rest.char_indices() {
                match quote {
                    Some(open) if c == open => quote = None,
                    None if c == '"' || c == '\'' && word.is_empty() => quote = Some(c),
                    None if c.is_whitespace() => {
                        end = i;
                        break;
                    }
                    // Nobody has line breaks in names, so the quotation mark was not one.
                    Some(_) if c == '\n' => {
                        end = i;
                        break;
                    }
                    _ => word.push(c),
                }
            }
            rest = &rest[end..];
            // The end of a line that goes on, directly behind a word.
            if rest.starts_with(['\n', '\r']) && word.ends_with('\\') {
                word.pop();
            }
            if !word.is_empty() {
                words.push(word);
            }
        }
    }
}

use openhighway_core::Result;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};

/// What a DEF refers to but does not contain. In micrometers.
#[derive(Debug, Default)]
pub(crate) struct TechSizes {
    /// Width and height of cells and macros.
    pub(crate) masters: HashMap<String, [f64; 2]>,
    /// Default width of wires by layer.
    pub(crate) widths: HashMap<String, f64>,
}

/// File written by the flow backends next to a DEF: a LEF reduced to the sizes. It has an extension
/// of its own because KLayout loads every `.lef` next to a DEF.
pub(crate) fn cells_path(def: &Path) -> PathBuf {
    let mut path = def.as_os_str().to_owned();
    path.push(".cells");
    path.into()
}

impl TechSizes {
    /// Takes the sizes from the file of the backends, or else from LEF files next to the DEF. If
    /// there are none, the reader estimates them.
    pub(crate) fn find(def: &Path) -> Result<Self> {
        let mut sizes = Self::default();
        match File::open(cells_path(def)) {
            Ok(file) => sizes.read(BufReader::new(file))?,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let dir = def.parent().map(std::fs::read_dir);
                for entry in dir.into_iter().flatten().flatten().flatten() {
                    let path = entry.path();
                    let is_lef = path.extension();
                    if is_lef.is_some_and(|e| e.eq_ignore_ascii_case("lef")) && path.is_file() {
                        sizes.read(BufReader::new(File::open(path)?))?;
                    }
                }
            }
            Err(e) => return Err(e.into()),
        }
        Ok(sizes)
    }

    pub(super) fn read(&mut self, mut lef: impl BufRead) -> Result<()> {
        let (mut layer, mut master) = (None::<String>, None::<String>);
        let mut line = Vec::new();
        loop {
            line.clear();
            if lef.read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&line);
            let words: Vec<&str> = text.split_whitespace().take(5).collect();
            match words[..] {
                ["MACRO", name, ..] => (master, layer) = (Some(name.into()), None),
                // `LAYER met1 ;` inside of vias and pins refers to a layer.
                ["LAYER", name] if master.is_none() => layer = Some(name.into()),
                ["WIDTH", width, ..] => {
                    if let (Some(layer), Ok(width)) = (layer.take(), width.parse()) {
                        self.widths.entry(layer).or_insert(width);
                    }
                }
                ["SIZE", width, by, height, ..] if by.eq_ignore_ascii_case("BY") => {
                    let size = (width.parse(), height.parse());
                    if let (Some(master), (Ok(width), Ok(height))) = (&master, size) {
                        self.masters.insert(master.clone(), [width, height]);
                    }
                }
                ["END", name, ..] if master.as_deref() == Some(name) => master = None,
                _ => {}
            }
        }
    }
}

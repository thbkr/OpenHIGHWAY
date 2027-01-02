//! Layouts that are compressed with gzip, such as `chip.gds.gz`.

use flate2::bufread::MultiGzDecoder;
use openhighway_core::{CoreError, Result};
use std::io::{BufRead, BufReader, ErrorKind, Read};

/// How compressed files begin.
const GZIP: [u8; 2] = [0x1f, 0x8b];

/// Whatever the file is called, like KLayout.
pub(crate) fn is_compressed(input: &mut impl BufRead) -> Result<bool> {
    Ok(input.fill_buf()?.starts_with(&GZIP))
}

/// Reads something out of a compressed file, and the rest of the file: only its end tells whether all of it is there
/// and as it was written. A layout may end before, so whoever reads it does not notice that.
pub(crate) fn read<T>(
    input: impl BufRead,
    content: impl FnOnce(&mut dyn Read) -> Result<T>,
) -> Result<T> {
    let mut input = BufReader::with_capacity(1 << 20, MultiGzDecoder::new(input));
    let found = content(&mut input);
    let rest = std::io::copy(&mut input, &mut std::io::sink());
    // Without a header, all before it is fine. Other programs ignore what comes then, such as the zeros of a tape.
    let is_in_data = input.get_ref().header().is_some();
    let problem = match rest {
        Ok(_) if is_in_data => return found,
        Ok(_) => {
            return Err(CoreError::Runtime(
                "the compressed file has no complete header. It is truncated or damaged, so export or copy it again"
                    .into(),
            ));
        }
        Err(problem) => problem,
    };
    match problem.kind() {
        ErrorKind::UnexpectedEof if is_in_data || found.is_err() => Err(CoreError::Runtime(
            "the compressed file ends too early. It is truncated, so export or copy it again"
                .into(),
        )),
        ErrorKind::InvalidInput | ErrorKind::InvalidData if is_in_data => Err(CoreError::Runtime(
            format!("the compressed file is damaged ({problem}), so export or copy it again"),
        )),
        ErrorKind::UnexpectedEof | ErrorKind::InvalidInput | ErrorKind::InvalidData => found,
        _ => Err(problem.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use std::io::Write;

    use crate::gds;
    use crate::gds::tests::Writer;

    fn compressed(content: &[u8]) -> Vec<u8> {
        let mut gzip = GzEncoder::new(Vec::new(), Default::default());
        gzip.write_all(content).unwrap();
        gzip.finish().unwrap()
    }

    /// The number of cells in a layout, or what is wrong with it.
    fn cells(data: &[u8]) -> std::result::Result<usize, String> {
        let library = read(data, |input| gds::read(input));
        library
            .map(|library| library.cells.len())
            .map_err(|e| e.to_string())
    }

    #[test]
    fn truncated_files_are_rejected_wherever_they_end() {
        let mut layout = Writer::new();
        for i in 0..50 {
            layout.cell(&format!("CELL{i}"), |w| w.rect(1, [i, 0, 7 * i + 5, i * i]));
        }
        let whole = compressed(layout.finish());
        assert_eq!(cells(&whole), Ok(50));
        // The last eight bytes are the checksum and the size. The layout is complete without them.
        for length in 2..whole.len() {
            let error = cells(&whole[..length]).unwrap_err();
            assert!(error.contains("compressed file"), "{length}: {error}");
            assert!(error.contains("It is truncated"), "{length}: {error}");
        }
        let mut damaged = whole.clone();
        let checksum = damaged.len() - 8;
        damaged[checksum] ^= 1;
        let error = cells(&damaged).unwrap_err();
        assert!(error.contains("is damaged (corrupt gzip"), "{error}");
        let mut damaged = whole.clone();
        damaged[whole.len() / 2] ^= 0xff;
        assert!(cells(&damaged).unwrap_err().contains("compressed file"));
    }

    #[test]
    fn a_layout_without_its_end_is_rejected() {
        let mut layout = Writer::new();
        layout.cell("TOP", |w| w.rect(1, [0, 0, 5, 5]));
        // The compression is complete, so it was already missing before.
        let error = cells(&compressed(&layout.0)).unwrap_err();
        assert!(error.contains("without its ENDLIB record"), "{error}");
        let error = cells(&compressed(b"text")).unwrap_err();
        assert!(error.contains("not a GDSII"), "{error}");
    }

    #[test]
    fn what_other_programs_accept_is_accepted() {
        let mut layout = Writer::new();
        layout.cell("TOP", |w| w.rect(1, [0, 0, 5, 5]));
        let mut content = layout.finish().to_vec();
        let whole = compressed(&content);
        for zeros in [1, 100, 2048] {
            let padded = [&whole[..], &vec![0; zeros]].concat();
            assert_eq!(cells(&padded), Ok(1), "{zeros}");
        }
        // `pigz` and `cat` write several parts.
        let (first, second) = content.split_at(content.len() / 2);
        let parts = [compressed(first), compressed(second)].concat();
        assert_eq!(cells(&parts), Ok(1));
        assert!(cells(&parts[..parts.len() - 3]).is_err());
        // Blocks of a tape.
        content.resize(2048, 0);
        assert_eq!(cells(&compressed(&content)), Ok(1));
    }
}

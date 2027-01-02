//! Numbers, strings and compressed blocks of an OASIS file.

use flate2::read::DeflateDecoder;
use openhighway_core::{CoreError, Result};
use std::io::Read;

pub(super) const MAGIC: &[u8] = b"%SEMI-OASIS\r\n";
/// Far beyond what a layout can have, and small enough that sums of two such numbers never overflow.
const MAX_DISTANCE: u64 = 1 << 40;

/// A position or a distance, in database units.
pub(super) type Offset = [i64; 2];

/// Where the copies of an element are, relative to the first one.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Repetition {
    /// Numbers of columns and rows, and the steps to the next ones.
    Grid([u32; 2], [Offset; 2]),
    /// The first one is included.
    Offsets(Vec<Offset>),
}

pub(super) struct Input<R> {
    file: R,
    /// How much of the file has been read.
    offset: u64,
    /// Contents of the last compressed block, which come before the rest of the file.
    block: Vec<u8>,
    position: usize,
}

impl<R: Read> Input<R> {
    /// Fails if it does not begin like an OASIS file.
    pub(super) fn open(file: R) -> Result<Self> {
        let mut input = Self {
            file,
            offset: 0,
            block: vec![],
            position: 0,
        };
        for expected in MAGIC {
            if input.byte().ok() != Some(*expected) {
                return Err(CoreError::Runtime("not an OASIS file".into()));
            }
        }
        Ok(input)
    }

    pub(super) fn error(&self, message: impl std::fmt::Display) -> CoreError {
        CoreError::Runtime(format!(
            "invalid OASIS data at byte {}: {message}",
            self.offset
        ))
    }

    fn too_short(&self) -> CoreError {
        self.error("the file ends too early, without a complete END record. It is truncated, so export or copy it again")
    }

    pub(super) fn byte(&mut self) -> Result<u8> {
        if let Some(byte) = self.block.get(self.position) {
            self.position += 1;
            return Ok(*byte);
        }
        let mut byte = [0];
        self.file
            .read_exact(&mut byte)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::UnexpectedEof => self.too_short(),
                _ => e.into(),
            })?;
        self.offset += 1;
        Ok(byte[0])
    }

    /// The length may be wrong, so it is not trusted before all of the bytes were there.
    fn bytes(&mut self, length: u64) -> Result<Vec<u8>> {
        let rest = &self.block[self.position..];
        if rest.is_empty() {
            let mut bytes = Vec::new();
            self.file.by_ref().take(length).read_to_end(&mut bytes)?;
            self.offset += bytes.len() as u64;
            return match bytes.len() as u64 == length {
                true => Ok(bytes),
                false => Err(self.too_short()),
            };
        }
        let length = usize::try_from(length).ok();
        let bytes = length.and_then(|length| rest.get(..length));
        let bytes = bytes.map(<[u8]>::to_vec).ok_or_else(|| {
            self.error("a string is longer than the compressed block that it is in")
        })?;
        self.position += bytes.len();
        Ok(bytes)
    }

    /// Seven bits per byte, the lowest ones first.
    pub(super) fn unsigned(&mut self) -> Result<u64> {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let byte = self.byte()?;
            let bits = u64::from(byte & 0x7F);
            // Any number of zeros may follow.
            if bits != 0 {
                if shift > 63 || bits << shift >> shift != bits {
                    return Err(self.error("a number has more than 64 bits"));
                }
                value |= bits << shift;
            }
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift = (shift + 7).min(64);
        }
    }

    pub(super) fn limited(&self, distance: i64) -> Result<i64> {
        match distance.unsigned_abs() <= MAX_DISTANCE {
            true => Ok(distance),
            false => Err(self.error("a coordinate is too large")),
        }
    }

    fn magnitude(&self, value: u64) -> Result<i64> {
        self.limited(i64::try_from(value).unwrap_or(i64::MAX))
    }

    pub(super) fn length(&mut self) -> Result<i64> {
        let value = self.unsigned()?;
        self.magnitude(value)
    }

    /// The lowest bit is the sign. Coordinates and 1-deltas.
    pub(super) fn signed(&mut self) -> Result<i64> {
        let value = self.unsigned()?;
        let magnitude = self.magnitude(value >> 1)?;
        Ok(if value & 1 == 0 {
            magnitude
        } else {
            -magnitude
        })
    }

    pub(super) fn real(&mut self) -> Result<f64> {
        let kind = self.unsigned()?;
        self.real_of(kind)
    }

    pub(super) fn real_of(&mut self, kind: u64) -> Result<f64> {
        let value = match kind {
            0 | 1 => self.unsigned()? as f64,
            2 | 3 => 1.0 / self.unsigned()? as f64,
            4 | 5 => self.unsigned()? as f64 / self.unsigned()? as f64,
            6 => {
                let mut bytes = [0; 4];
                for byte in &mut bytes {
                    *byte = self.byte()?;
                }
                return Ok(f32::from_le_bytes(bytes).into());
            }
            7 => {
                let mut bytes = [0; 8];
                for byte in &mut bytes {
                    *byte = self.byte()?;
                }
                return Ok(f64::from_le_bytes(bytes));
            }
            _ => return Err(self.error(format!("unknown kind of number {kind}"))),
        };
        Ok(if kind % 2 == 1 { -value } else { value })
    }

    pub(super) fn string(&mut self) -> Result<String> {
        let length = self.unsigned()?;
        let bytes = self.bytes(length)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A direction that is a multiple of 45 degrees, and a distance in each axis.
    fn towards(&self, direction: u64, distance: u64) -> Result<Offset> {
        let d = self.magnitude(distance)?;
        Ok(match direction {
            0 => [d, 0],
            1 => [0, d],
            2 => [-d, 0],
            3 => [0, -d],
            4 => [d, d],
            5 => [-d, d],
            6 => [-d, -d],
            _ => [d, -d],
        })
    }

    /// In any direction.
    fn g_delta(&mut self) -> Result<Offset> {
        let first = self.unsigned()?;
        if first & 1 == 0 {
            return self.towards(first >> 1 & 7, first >> 4);
        }
        let x = self.magnitude(first >> 2)?;
        Ok([if first & 2 == 0 { x } else { -x }, self.signed()?])
    }

    fn add(&self, a: Offset, b: Offset) -> Result<Offset> {
        Ok([self.limited(a[0] + b[0])?, self.limited(a[1] + b[1])?])
    }

    /// The corners of a polygon or a path, relative to the first one.
    pub(super) fn points(&mut self, is_closed: bool) -> Result<Vec<Offset>> {
        let kind = self.unsigned()?;
        let count = self.unsigned()?;
        let mut points = vec![[0; 2]];
        let mut at = [0; 2];
        let mut step = [0; 2];
        for i in 0..count {
            step = match kind {
                0 | 1 => {
                    let mut step = [0; 2];
                    step[(kind + i) as usize % 2] = self.signed()?;
                    step
                }
                2 => {
                    let value = self.unsigned()?;
                    self.towards(value & 3, value >> 2)?
                }
                3 => {
                    let value = self.unsigned()?;
                    self.towards(value & 7, value >> 3)?
                }
                4 => self.g_delta()?,
                5 => {
                    let change = self.g_delta()?;
                    self.add(step, change)?
                }
                _ => return Err(self.error(format!("unknown kind of point list {kind}"))),
            };
            at = self.add(at, step)?;
            points.push(at);
        }
        // The last corner of polygons with alternating directions is left out.
        if is_closed && kind < 2 {
            let mut last = at;
            last[(kind + count) as usize % 2] = 0;
            points.push(last);
        }
        Ok(points)
    }

    fn count(&mut self) -> Result<u32> {
        let count = self.unsigned()?.checked_add(2);
        let count = count.and_then(|count| u32::try_from(count).ok());
        count.ok_or_else(|| self.error("a repetition has too many elements"))
    }

    fn grid(&self, counts: [u32; 2], steps: [Offset; 2]) -> Result<Repetition> {
        for (count, step) in counts.into_iter().zip(steps) {
            for step in step {
                let end = step.checked_mul(i64::from(count));
                self.limited(end.unwrap_or(i64::MAX))?;
            }
        }
        Ok(Repetition::Grid(counts, steps))
    }

    /// None if it is the same as before.
    pub(super) fn repetition(&mut self) -> Result<Option<Repetition>> {
        let kind = self.unsigned()?;
        let repetition = match kind {
            0 => return Ok(None),
            1 => {
                let counts = [self.count()?, self.count()?];
                let steps = [[self.length()?, 0], [0, self.length()?]];
                self.grid(counts, steps)?
            }
            2 => {
                let counts = [self.count()?, 1];
                let step = self.length()?;
                self.grid(counts, [[step, 0], [0, 0]])?
            }
            3 => {
                let counts = [1, self.count()?];
                let step = self.length()?;
                self.grid(counts, [[0, 0], [0, step]])?
            }
            8 => {
                let counts = [self.count()?, self.count()?];
                let steps = [self.g_delta()?, self.g_delta()?];
                self.grid(counts, steps)?
            }
            9 => {
                let counts = [self.count()?, 1];
                let step = self.g_delta()?;
                self.grid(counts, [step, [0, 0]])?
            }
            4..=7 | 10 | 11 => {
                let count = self.count()?;
                let grid = match kind {
                    5 | 7 | 11 => self.length()?,
                    _ => 1,
                };
                let mut at = [0; 2];
                let mut offsets = vec![at];
                for _ in 1..count {
                    let step = match kind {
                        4 | 5 => [self.length()?, 0],
                        6 | 7 => [0, self.length()?],
                        _ => self.g_delta()?,
                    };
                    let step = step.map(|v| v.checked_mul(grid).unwrap_or(i64::MAX));
                    let step = [self.limited(step[0])?, self.limited(step[1])?];
                    at = self.add(at, step)?;
                    offsets.push(at);
                }
                Repetition::Offsets(offsets)
            }
            _ => return Err(self.error(format!("unknown kind of repetition {kind}"))),
        };
        Ok(Some(repetition))
    }

    /// Continues with the contents of a compressed block, whose record has begun.
    pub(super) fn open_block(&mut self) -> Result<()> {
        if self.position < self.block.len() {
            return Err(self.error("a compressed block is inside another one"));
        }
        let kind = self.unsigned()?;
        if kind != 0 {
            return Err(self.error(format!("unknown kind of compression {kind}")));
        }
        let (length, compressed) = (self.unsigned()?, self.unsigned()?);
        let compressed = self.bytes(compressed)?;
        self.block.clear();
        self.position = 0;
        // One more shows that the length is wrong.
        let mut contents = DeflateDecoder::new(&compressed[..]).take(length.saturating_add(1));
        let read = contents.read_to_end(&mut self.block);
        if read.is_err() || self.block.len() as u64 != length {
            self.block.clear();
            return Err(self.error("a compressed block is damaged"));
        }
        Ok(())
    }
}

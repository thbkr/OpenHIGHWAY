//! Frames as files that every program can show.

use openhighway_core::{CoreError, Result};
use png::{BitDepth, ColorType, Encoder, EncodingError};

use crate::RenderedFrame;

impl RenderedFrame {
    /// The frame as a PNG file. Frames have nothing behind them, so there is no transparency.
    pub fn to_png(&self) -> Result<Vec<u8>> {
        let failed =
            |e: EncodingError| CoreError::Runtime(format!("the picture is not valid: {e}"));
        let pixels = self.rgba.chunks_exact(4);
        let rgb: Vec<u8> = pixels
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect();
        let mut file = Vec::new();
        let mut encoder = Encoder::new(&mut file, self.width_px, self.height_px);
        encoder.set_color(ColorType::Rgb);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(failed)?;
        writer.write_image_data(&rgb).map_err(failed)?;
        writer.finish().map_err(failed)?;
        Ok(file)
    }
}

/// A frame as a PNG file, see [`RenderedFrame::to_png`].
pub fn encode_png(frame: &RenderedFrame) -> Result<Vec<u8>> {
    frame.to_png()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn pictures_keep_their_pixels() {
        let mut frame = RenderedFrame {
            width_px: 2,
            height_px: 1,
            rgba: vec![1, 2, 3, 255, 250, 251, 252, 255],
            backend_name: "test",
            rendered_primitives: 0,
        };
        let file = encode_png(&frame).unwrap();
        assert!(file.starts_with(b"\x89PNG\r\n\x1a\n"));
        let mut reader = png::Decoder::new(Cursor::new(file)).read_info().unwrap();
        let mut pixels = vec![0; 6];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(pixels, [1, 2, 3, 250, 251, 252]);

        frame.height_px = 2;
        assert!(frame.to_png().is_err());
    }
}

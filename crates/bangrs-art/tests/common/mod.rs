use image::{DynamicImage, ImageFormat, RgbImage};
use std::io::Cursor;

/// A black picture, encoded.
pub fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::from(RgbImage::new(w, h))
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

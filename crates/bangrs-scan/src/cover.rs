//! Reads the cover embedded in a file's tag.

use bangrs_core::Cover;
use image::{DynamicImage, ImageFormat, RgbaImage, load_from_memory};
use lofty::picture::PictureType;
use lofty::tag::Tag;
use std::collections::HashMap;
use std::io::{self, Cursor};

/// The longest side of a stored cover, in pixels.
pub const COVER_EDGE: u32 = 256;

/// Covers seen so far in one scan, by a hash of the encoded picture.
/// `None` marks a picture that can't be decoded, so it is tried once.
pub type Covers = HashMap<u64, Option<Cover>>;

/// The file's front cover, or its first picture if none is marked so.
pub fn cover_of(tag: &Tag, covers: &mut Covers) -> Option<Cover> {
    let data = tag
        .get_picture_type(PictureType::CoverFront)
        .or_else(|| tag.pictures().first())?
        .data();
    covers
        .entry(fnv1a(data))
        .or_insert_with(|| decode_cover(data))
        .clone()
}

/// Decode a picture and shrink it to fit `COVER_EDGE`. A smaller picture
/// keeps its size, since `thumbnail` would enlarge it.
pub fn decode_cover(data: &[u8]) -> Option<Cover> {
    let full = load_from_memory(data).ok()?;
    let small = match full.width().max(full.height()) > COVER_EDGE {
        true => full.thumbnail(COVER_EDGE, COVER_EDGE),
        false => full,
    };
    Some(from_image(small))
}

fn from_image(img: DynamicImage) -> Cover {
    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    Cover::new(width, height, rgba.into_raw())
}

/// The standard starting value and multiplier for 64-bit FNV-1a.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// A 64-bit FNV-1a hash. Saved files are named by it, so it must never
/// change. `DefaultHasher` may, between Rust versions.
pub fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(FNV_OFFSET_BASIS, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(FNV_PRIME)
    })
}

/// A cover as PNG, at the size it is held in memory.
pub fn encode_cover(cover: &Cover) -> io::Result<Vec<u8>> {
    let (width, height) = cover.size();
    let image = RgbaImage::from_raw(width, height, cover.rgba().to_vec())
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok(png.into_inner())
}

//! Reads the cover embedded in a file's tag.

use bangrs_core::Cover;
use image::{DynamicImage, load_from_memory};
use lofty::picture::PictureType;
use lofty::tag::Tag;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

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
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    covers
        .entry(hasher.finish())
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

/// Stub.
pub fn fnv1a(_data: &[u8]) -> u64 {
    0
}

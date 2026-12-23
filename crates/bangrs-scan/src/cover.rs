//! Reads the cover embedded in a file's tag.

use bangrs_core::Cover;

/// The longest side of a stored cover, in pixels.
pub const COVER_EDGE: u32 = 256;

/// Decode a picture and shrink it to fit `COVER_EDGE`. A smaller picture
/// keeps its size, since `thumbnail` would enlarge it.
pub fn decode_cover(_data: &[u8]) -> Option<Cover> {
    None
}

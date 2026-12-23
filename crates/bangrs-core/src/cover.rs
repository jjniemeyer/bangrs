//! Cover art as decoded pixels. No image decoding and no Slint here.

use std::fmt;
use std::sync::Arc;

/// A decoded cover, shared by every track that carries the same picture.
/// Two covers are equal when they share the same pixels in memory, so
/// comparing tracks never compares pixels.
#[derive(Clone)]
pub struct Cover(Arc<Pixels>);

struct Pixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Cover {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self(Arc::new(Pixels {
            width,
            height,
            rgba,
        }))
    }
    pub fn size(&self) -> (u32, u32) {
        (self.0.width, self.0.height)
    }
    /// Rows from the top, 4 bytes per pixel, alpha not premultiplied.
    pub fn rgba(&self) -> &[u8] {
        &self.0.rgba
    }
}

impl PartialEq for Cover {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Cover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cover({}x{})", self.0.width, self.0.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_are_equal_and_copies_are_not() {
        let c = Cover::new(1, 1, vec![0; 4]);
        assert_eq!(c.clone(), c);
        assert_ne!(Cover::new(1, 1, vec![0; 4]), c);
    }

    #[test]
    fn debug_prints_only_the_size() {
        let c = Cover::new(2, 3, vec![0; 24]);
        assert_eq!(format!("{c:?}"), "Cover(2x3)");
    }
}

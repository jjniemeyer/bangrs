//! Covers kept between runs.

use bangrs_core::{Cover, ReleaseId};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// How long "this release has no cover" is believed.
pub const NONE_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, PartialEq)]
pub enum Found {
    Cover(Cover),
    /// The archive said there is none, less than `NONE_FOR` ago.
    NoCover,
    Unknown,
}

/// A folder of covers. Without a folder it holds nothing.
pub struct DiskCache {
    dir: Option<PathBuf>,
}

impl DiskCache {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }

    pub fn look(&self, _: ReleaseId, _: SystemTime) -> Found {
        // Only so that the field counts as used.
        let _ = &self.dir;
        Found::Unknown
    }

    pub fn save(&self, _: ReleaseId, _: &[u8]) {}

    pub fn save_none(&self, _: ReleaseId) {}
}

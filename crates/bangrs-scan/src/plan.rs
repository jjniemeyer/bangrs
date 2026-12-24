//! Compares a known library with the files on disk. Nothing is opened.

use crate::scanner::{Found, Stamp, Walk};
use bangrs_core::Track;
use camino::Utf8PathBuf;

/// A file as it was last read. `track` is `None` if it couldn't be.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: Utf8PathBuf,
    pub stamp: Stamp,
    pub track: Option<Track>,
}

#[derive(Debug)]
pub enum Step {
    Keep(Entry),
    /// Read this file. It replaces the track, if there was one.
    Read(Found, Option<Track>),
}

#[derive(Debug)]
pub struct Plan {
    /// One step per file of the new library.
    pub steps: Vec<Step>,
    /// Tracks whose files are gone.
    pub removed: usize,
    /// Every file is as it was, and none is gone.
    pub unchanged: bool,
}

/// Stub.
pub fn plan(_known: Vec<Entry>, _walk: Walk, _reread: bool) -> Option<Plan> {
    Some(Plan {
        steps: vec![],
        removed: 0,
        unchanged: true,
    })
}

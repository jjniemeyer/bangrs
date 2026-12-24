//! Compares a known library with the files on disk. Nothing is opened.

use crate::scanner::{Found, Stamp, Walk};
use bangrs_core::Track;
use camino::Utf8PathBuf;
use std::collections::HashMap;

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

/// `None` when the folder looks unavailable: no audio files where there
/// were some. A missing file inside a folder that couldn't be read is kept.
/// `reread` reads every file, changed or not.
pub fn plan(known: Vec<Entry>, walk: Walk, reread: bool) -> Option<Plan> {
    if walk.files.is_empty() && !known.is_empty() {
        return None;
    }
    let before = known.len();
    let mut known: HashMap<Utf8PathBuf, Entry> =
        known.into_iter().map(|e| (e.path.clone(), e)).collect();
    let found: Vec<Step> = walk
        .files
        .into_iter()
        .map(|f| match known.remove(&f.path) {
            Some(e) if e.stamp == f.stamp && !reread => Step::Keep(e),
            old => Step::Read(f, old.and_then(|e| e.track)),
        })
        .collect();

    let mut missing: Vec<Entry> = known.into_values().collect();
    missing.sort_by(|a, b| a.path.cmp(&b.path));
    let (kept, gone): (Vec<Entry>, Vec<Entry>) = missing.into_iter().partition(|e| {
        let path = e.path.as_std_path();
        walk.unreadable.iter().any(|p| path.starts_with(p))
    });
    let steps: Vec<Step> = found
        .into_iter()
        .chain(kept.into_iter().map(Step::Keep))
        .collect();
    Some(Plan {
        unchanged: steps.len() == before && steps.iter().all(|s| matches!(s, Step::Keep(_))),
        removed: gone.iter().filter(|e| e.track.is_some()).count(),
        steps,
    })
}

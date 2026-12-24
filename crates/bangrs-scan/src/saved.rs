//! Libraries kept between runs.

use crate::cover::Covers;
use crate::plan::Entry;
use crate::scanner::Scanner;
use std::io;
use std::path::{Path, PathBuf};

/// Where libraries are kept. Without folders it holds nothing.
#[derive(Default)]
pub struct Store {
    /// Libraries and covers.
    pub cache: Option<PathBuf>,
    /// The file that names the last folder opened.
    pub last: Option<PathBuf>,
}

impl Store {
    /// Stub.
    pub fn last(&self) -> Option<PathBuf> {
        None
    }

    /// Stub.
    pub fn remember(&self, _root: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Stub.
    pub fn load(
        &self,
        _root: &Path,
        _scanner: &dyn Scanner,
        _covers: &mut Covers,
    ) -> Option<Vec<Entry>> {
        None
    }

    /// Stub.
    pub fn save(&self, _root: &Path, _entries: &[Entry], _covers: &Covers) -> io::Result<()> {
        Ok(())
    }
}

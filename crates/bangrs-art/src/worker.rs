//! Serves cover requests, one at a time, on its own thread.

use crate::disk::DiskCache;
use crate::source::CoverSource;
use bangrs_core::{Cover, ReleaseId};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The pause after each download.
pub const GAP: Duration = Duration::from_secs(1);

pub struct CoverWorker<S> {
    pub cache: DiskCache,
    pub source: S,
    /// The switch in the window. Off, only the disk is read.
    pub online: Arc<AtomicBool>,
    pub gap: Duration,
}

impl<S: CoverSource> CoverWorker<S> {
    /// Serve requests until every sender is gone. The newest request is
    /// downloaded first.
    pub fn run(&self, _: Receiver<ReleaseId>, _: impl Fn(ReleaseId, Cover)) {}
}

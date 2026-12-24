//! Serves cover requests, one at a time, on its own thread.

use crate::disk::{DiskCache, Found};
use crate::source::CoverSource;
use bangrs_core::{Cover, ReleaseId};
use bangrs_scan::cover::decode_cover;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

/// The pause after each download.
pub const GAP: Duration = Duration::from_secs(1);

pub struct CoverWorker<S> {
    pub cache: DiskCache,
    pub source: S,
    /// The switch in the window. Off, only the disk is read.
    pub online: Arc<AtomicBool>,
    pub gap: Duration,
}

enum Next {
    Look(ReleaseId),
    Fetch,
    Stop,
}

/// Wait for a request. With downloads waiting, wait only until the pause
/// is over. Requests already in the channel come before a download.
fn next(requests: &Receiver<ReleaseId>, waiting: &[ReleaseId], ready_at: Instant) -> Next {
    let pause = ready_at.saturating_duration_since(Instant::now());
    let got = match waiting.is_empty() {
        true => requests.recv().map_err(RecvTimeoutError::from),
        false => requests.recv_timeout(pause),
    };
    match got {
        Ok(id) => Next::Look(id),
        Err(RecvTimeoutError::Timeout) => Next::Fetch,
        Err(RecvTimeoutError::Disconnected) => Next::Stop,
    }
}

impl<S: CoverSource> CoverWorker<S> {
    /// Serve requests until every sender is gone. `waiting` is a stack, so
    /// the newest request is downloaded first.
    pub fn run(&self, requests: Receiver<ReleaseId>, deliver: impl Fn(ReleaseId, Cover)) {
        let mut waiting: Vec<ReleaseId> = Vec::new();
        let mut ready_at = Instant::now();
        loop {
            match next(&requests, &waiting, ready_at) {
                Next::Look(id) => self.look(id, &mut waiting, &deliver),
                Next::Fetch => {
                    let id = waiting.pop().filter(|_| self.is_online());
                    if let Some(id) = id {
                        self.fetch(id, &deliver);
                        ready_at = Instant::now() + self.gap;
                    }
                }
                Next::Stop => return,
            }
        }
    }

    /// Hand over a cover from the disk, or put the release on top of the
    /// stack.
    fn look(
        &self,
        id: ReleaseId,
        waiting: &mut Vec<ReleaseId>,
        deliver: &impl Fn(ReleaseId, Cover),
    ) {
        match self.cache.look(id, SystemTime::now()) {
            Found::Cover(cover) => deliver(id, cover),
            Found::Unknown if self.is_online() => {
                waiting.retain(|w| *w != id);
                waiting.push(id);
            }
            Found::Unknown | Found::NoCover => {}
        }
    }

    fn fetch(&self, id: ReleaseId, deliver: &impl Fn(ReleaseId, Cover)) {
        match self.source.front(id) {
            Ok(Some(data)) => match decode_cover(&data) {
                Some(cover) => {
                    self.cache.save(id, &data);
                    deliver(id, cover);
                }
                None => tracing::warn!("the cover of {id} can't be read"),
            },
            Ok(None) => self.cache.save_none(id),
            Err(e) => tracing::warn!("no cover for {id} this time: {e}"),
        }
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed)
    }
}

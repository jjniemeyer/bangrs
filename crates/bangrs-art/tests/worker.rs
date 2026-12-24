//! `CoverWorker` with a scripted source.
//!
//! `run` returns once the last sender is gone, so most tests call it on
//! their own thread, and the last scripted download drops the sender.

mod common;

use bangrs_art::{CoverSource, CoverWorker, DiskCache, FetchError, Found};
use bangrs_core::ReleaseId;
use common::png;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempDir;

type Answer = Result<Option<Vec<u8>>, FetchError>;
/// Runs during a download, so it can also ask for more, flip the switch,
/// or drop the last sender to end the worker.
type Step = Box<dyn FnOnce() -> Answer + Send>;

/// Answers downloads from a script, and records what was asked and when.
struct Script {
    steps: RefCell<VecDeque<Step>>,
    asked: RefCell<Vec<(u128, Instant)>>,
    /// Holds the cache's folder open for the length of the test.
    _dir: TempDir,
}

impl Script {
    fn ids(&self) -> Vec<u128> {
        self.asked.borrow().iter().map(|(id, _)| *id).collect()
    }
}

impl CoverSource for Script {
    fn front(&self, id: ReleaseId) -> Answer {
        self.asked.borrow_mut().push((id.0, Instant::now()));
        let step = self.steps.borrow_mut().pop_front();
        step.expect("an unexpected download")()
    }
}

/// A worker that is switched on and doesn't pause.
fn worker_with(steps: Vec<Step>) -> CoverWorker<Script> {
    let dir = tempfile::tempdir().unwrap();
    CoverWorker {
        cache: DiskCache::new(Some(dir.path().into())),
        source: Script {
            steps: RefCell::new(steps.into()),
            asked: RefCell::default(),
            _dir: dir,
        },
        online: Arc::new(AtomicBool::new(true)),
        gap: Duration::ZERO,
    }
}

/// A download that finds no cover.
fn none() -> Step {
    Box::new(|| Ok(None))
}

/// The last download: it finds no cover, and ends the worker.
fn last(tx: mpsc::Sender<ReleaseId>) -> Step {
    Box::new(move || {
        drop(tx);
        Ok(None)
    })
}

fn ask(tx: &mpsc::Sender<ReleaseId>, ids: &[u128]) {
    ids.iter().for_each(|&id| tx.send(ReleaseId(id)).unwrap());
}

/// What the disk knows about a release.
fn on_disk(worker: &CoverWorker<Script>, id: u128) -> Found {
    worker.cache.look(ReleaseId(id), SystemTime::now())
}

/// Run on a thread for 50 ms with the sender kept, then end the worker.
/// Dropping the sender earlier would stop it before it downloads
/// anything, whatever the switch says.
fn run_a_while(
    worker: CoverWorker<Script>,
    tx: mpsc::Sender<ReleaseId>,
    requests: mpsc::Receiver<ReleaseId>,
) -> CoverWorker<Script> {
    let thread = thread::spawn(move || {
        worker.run(requests, |_, _| {});
        worker
    });
    thread::sleep(Duration::from_millis(50));
    drop(tx);
    thread.join().unwrap()
}

#[test]
fn a_cover_on_disk_needs_no_download() {
    let (tx, requests) = mpsc::channel();
    let worker = worker_with(vec![]);
    worker.online.store(false, Ordering::Relaxed);
    worker.cache.save(ReleaseId(1), &png(3, 2));
    ask(&tx, &[1]);
    drop(tx);
    let got = RefCell::new(vec![]);
    worker.run(requests, |id, c| got.borrow_mut().push((id.0, c.size())));
    assert_eq!(*got.borrow(), [(1, (3, 2))]);
    assert!(worker.source.ids().is_empty());
}

#[test]
fn a_download_is_delivered_and_saved() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1]);
    let found: Step = Box::new(move || {
        drop(tx);
        Ok(Some(png(3, 2)))
    });
    let worker = worker_with(vec![found]);
    let got = RefCell::new(vec![]);
    worker.run(requests, |id, c| got.borrow_mut().push((id.0, c.size())));
    assert_eq!(*got.borrow(), [(1, (3, 2))]);
    assert!(matches!(on_disk(&worker, 1), Found::Cover(_)));
}

#[test]
fn the_newest_request_is_downloaded_first() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1, 2, 3]);
    let worker = worker_with(vec![none(), none(), last(tx)]);
    worker.run(requests, |_, _| {});
    assert_eq!(worker.source.ids(), [3, 2, 1]);
}

#[test]
fn a_request_during_the_pause_goes_first() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1, 2]);
    let more = tx.clone();
    let ask_for_3: Step = Box::new(move || {
        ask(&more, &[3]);
        Ok(None)
    });
    let worker = worker_with(vec![ask_for_3, none(), last(tx)]);
    worker.run(requests, |_, _| {});
    assert_eq!(worker.source.ids(), [2, 3, 1]);
}

#[test]
fn asking_twice_downloads_once() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1, 2, 1]);
    let worker = worker_with(vec![none(), last(tx)]);
    worker.run(requests, |_, _| {});
    assert_eq!(worker.source.ids(), [1, 2]);
}

#[test]
fn no_cover_is_remembered() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1]);
    let worker = worker_with(vec![last(tx)]);
    worker.run(requests, |_, _| {});
    assert_eq!(on_disk(&worker, 1), Found::NoCover);
}

/// Give `answer` to two requests for the same release. Both must reach
/// the source, with nothing delivered or saved.
fn assert_asked_again(answer: fn() -> Answer) {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1]);
    let more = tx.clone();
    let first: Step = Box::new(move || {
        ask(&more, &[1]);
        answer()
    });
    let second: Step = Box::new(move || {
        drop(tx);
        answer()
    });
    let worker = worker_with(vec![first, second]);
    let delivered = RefCell::new(0);
    worker.run(requests, |_, _| *delivered.borrow_mut() += 1);
    assert_eq!(worker.source.ids(), [1, 1]);
    assert_eq!(on_disk(&worker, 1), Found::Unknown);
    assert_eq!(*delivered.borrow(), 0);
}

#[test]
fn a_failure_is_asked_again() {
    assert_asked_again(|| Err(FetchError("offline".into())));
}

#[test]
fn an_unreadable_download_is_asked_again() {
    assert_asked_again(|| Ok(Some(b"not a picture".to_vec())));
}

#[test]
fn switched_off_nothing_is_downloaded() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1]);
    let worker = worker_with(vec![]);
    worker.online.store(false, Ordering::Relaxed);
    let worker = run_a_while(worker, tx, requests);
    assert!(worker.source.ids().is_empty());
}

#[test]
fn switching_off_drops_what_waits() {
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1, 2]);
    let online = Arc::new(AtomicBool::new(true));
    let switch = online.clone();
    let switch_off: Step = Box::new(move || {
        switch.store(false, Ordering::Relaxed);
        Ok(None)
    });
    let worker = CoverWorker {
        online,
        ..worker_with(vec![switch_off])
    };
    let worker = run_a_while(worker, tx, requests);
    assert_eq!(worker.source.ids(), [2]);
}

#[test]
fn downloads_are_spaced() {
    let gap = Duration::from_millis(50);
    let (tx, requests) = mpsc::channel();
    ask(&tx, &[1, 2]);
    let worker = CoverWorker {
        gap,
        ..worker_with(vec![none(), last(tx)])
    };
    worker.run(requests, |_, _| {});
    let asked = worker.source.asked.borrow();
    let gaps: Vec<Duration> = asked.windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert_eq!(gaps.len(), 1, "two downloads");
    assert!(gaps[0] >= gap, "{gaps:?}");
}

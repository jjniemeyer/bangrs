use bangrs_core::{AudioFormat, Track, TrackId};
use bangrs_scan::cover::Covers;
use bangrs_scan::{FakeScanner, Found, ScanError, Scanner, Walk};
use bangrs_ui::dispatcher::SpyDispatcher;
use bangrs_ui::pick_handler::on_pick_library;
use bangrs_ui::pick_state::PickState;
use bangrs_ui::picker::FolderPicker;
use bangrs_ui::side_effects::UiSideEffects;
use camino::Utf8PathBuf;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

// ----- Fakes -----

struct FakeFolderPicker {
    result: Option<PathBuf>,
    sleep: Duration,
    ran_on: Mutex<Option<ThreadId>>,
}

impl FakeFolderPicker {
    fn new(result: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            result,
            sleep: Duration::ZERO,
            ran_on: Mutex::new(None),
        })
    }

    fn with_sleep(self: Arc<Self>, d: Duration) -> Arc<Self> {
        // Construct a new Arc; mutating shared state via Arc::get_mut would
        // race with worker threads.
        Arc::new(Self {
            result: self.result.clone(),
            sleep: d,
            ran_on: Mutex::new(None),
        })
    }

    fn ran_on(&self) -> Option<ThreadId> {
        *self.ran_on.lock().unwrap()
    }
}

impl FolderPicker for FakeFolderPicker {
    fn pick_folder(&self) -> Option<PathBuf> {
        *self.ran_on.lock().unwrap() = Some(std::thread::current().id());
        std::thread::sleep(self.sleep);
        self.result.clone()
    }
}

#[derive(Default)]
struct RecordingSideEffects {
    inner: Mutex<RecordingState>,
}

#[derive(Default)]
struct RecordingState {
    applied: Vec<(PathBuf, Vec<Track>, usize)>,
    banners: Vec<String>,
    progress: Vec<usize>,
}

impl RecordingSideEffects {
    fn applied_paths(&self) -> Vec<PathBuf> {
        self.inner
            .lock()
            .unwrap()
            .applied
            .iter()
            .map(|(p, _, _)| p.clone())
            .collect()
    }

    fn applied(&self) -> Vec<(PathBuf, Vec<Track>, usize)> {
        self.inner.lock().unwrap().applied.clone()
    }

    fn progress(&self) -> Vec<usize> {
        self.inner.lock().unwrap().progress.clone()
    }

    fn banners(&self) -> Vec<String> {
        self.inner.lock().unwrap().banners.clone()
    }
}

impl UiSideEffects for RecordingSideEffects {
    fn apply_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize) {
        self.inner
            .lock()
            .unwrap()
            .applied
            .push((path, tracks, skipped));
    }

    fn set_banner(&self, message: String) {
        self.inner.lock().unwrap().banners.push(message);
    }

    fn scan_progress(&self, files_seen: usize) {
        self.inner.lock().unwrap().progress.push(files_seen);
    }
}

/// A scanner that announces when its scan starts, then waits for `go`
/// before yielding its items. Replaces sleep-based timing.
struct WaitingScanner {
    started: Mutex<mpsc::Sender<()>>,
    go: Mutex<mpsc::Receiver<()>>,
    inner: FakeScanner,
}

/// The scanner, a receiver that fires when the scan starts, and the
/// sender that releases it.
fn waiting_scanner(
    items: Vec<Track>,
) -> (Arc<WaitingScanner>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let scanner = Arc::new(WaitingScanner {
        started: Mutex::new(started_tx),
        go: Mutex::new(go_rx),
        inner: FakeScanner {
            items: items.into_iter().map(Ok).collect(),
        },
    });
    (scanner, started_rx, go_tx)
}

impl Scanner for WaitingScanner {
    fn walk(&self, root: &Path) -> Walk {
        self.started.lock().unwrap().send(()).unwrap();
        self.go.lock().unwrap().recv().unwrap();
        self.inner.walk(root)
    }

    fn read(
        &self,
        found: &Found,
        known: Option<TrackId>,
        covers: &mut Covers,
    ) -> Result<Track, ScanError> {
        self.inner.read(found, known, covers)
    }

    fn next_id(&self) -> TrackId {
        self.inner.next_id()
    }
}

const WAIT: Duration = Duration::from_secs(5);

/// Block until the dispatcher holds `n` queued closures.
fn wait_for_dispatches(dispatcher: &SpyDispatcher, n: usize) {
    let start = Instant::now();
    while dispatcher.dispatched_count() < n {
        assert!(
            start.elapsed() < WAIT,
            "timed out waiting for {n} dispatches"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn track_at(id: u64, dir: &str, disc: u32, n: u32) -> Track {
    Track {
        path: Utf8PathBuf::from(format!("{dir}/{id}.flac")),
        disc: Some(disc),
        track_number: Some(n),
        ..track(id, "t")
    }
}

fn track(id: u64, title: &str) -> Track {
    Track {
        id: TrackId(id),
        path: Utf8PathBuf::from(format!("/tmp/{title}.flac")),
        title: title.to_string(),
        artist: None,
        album: None,
        duration: Duration::from_secs(30),
        sample_rate: 44_100,
        channels: 2,
        replay_gain_db: None,
        disc: None,
        track_number: None,
        album_artist: None,
        format: AudioFormat::MP3,
        cover: None,
        release: None,
    }
}

// ----- Tests -----

#[test]
fn pick_handler_returns_immediately() {
    // Slow picker (200 ms) + slow scanner (default).
    let picker = FakeFolderPicker::new(Some("/lib".into())).with_sleep(Duration::from_millis(200));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner { items: vec![] });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects: Arc<dyn UiSideEffects> = Arc::new(RecordingSideEffects::default());

    let start = Instant::now();
    on_pick_library(picker, scanner, dispatcher, pick_state, side_effects);
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "on_pick_library must return immediately, not block on the picker"
    );
}

#[test]
fn dialog_runs_off_caller_thread() {
    let caller = std::thread::current().id();
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner { items: vec![] });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects: Arc<dyn UiSideEffects> = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        picker.clone(),
        scanner,
        dispatcher,
        pick_state,
        side_effects,
    );
    // Give the worker thread time to call into picker.
    std::thread::sleep(Duration::from_millis(50));

    assert_ne!(
        picker.ran_on().expect("picker should have been called"),
        caller,
        "picker.pick_folder must run on a worker thread, not the caller"
    );
}

#[test]
fn cancel_is_noop() {
    let picker = FakeFolderPicker::new(None); // user cancels
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner { items: vec![] });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects = Arc::new(RecordingSideEffects::default());
    let side_effects_dyn: Arc<dyn UiSideEffects> = side_effects.clone();

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        pick_state,
        side_effects_dyn,
    );
    std::thread::sleep(Duration::from_millis(50));
    dispatcher.flush();

    assert_eq!(
        dispatcher.dispatched_count(),
        0,
        "cancelled pick must not dispatch a UI-thread closure"
    );
    assert!(
        side_effects.applied_paths().is_empty(),
        "cancelled pick must not call apply_library"
    );
    assert!(
        side_effects.banners().is_empty(),
        "cancelled pick must not set a banner"
    );
}

#[test]
fn scan_error_routes_to_banner() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner {
        items: vec![Err(ScanError::UnsupportedFormat("disk full".into()))],
    });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects = Arc::new(RecordingSideEffects::default());
    let side_effects_dyn: Arc<dyn UiSideEffects> = side_effects.clone();

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        pick_state,
        side_effects_dyn,
    );
    std::thread::sleep(Duration::from_millis(50));
    dispatcher.flush();

    let banners = side_effects.banners();
    assert_eq!(
        banners.len(),
        1,
        "scan error must produce exactly one banner"
    );
    assert!(
        banners[0].starts_with("Library scan failed:"),
        "banner text format wrong: {:?}",
        banners[0]
    );
    assert!(
        side_effects.applied_paths().is_empty(),
        "a scan where every file failed must NOT call apply_library"
    );
}

#[test]
fn successful_scan_calls_apply_library() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner {
        items: vec![Ok(track(1, "Alpha")), Ok(track(2, "Beta"))],
    });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects = Arc::new(RecordingSideEffects::default());
    let side_effects_dyn: Arc<dyn UiSideEffects> = side_effects.clone();

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        pick_state,
        side_effects_dyn,
    );
    std::thread::sleep(Duration::from_millis(50));
    dispatcher.flush();

    let applied = side_effects.applied_paths();
    assert_eq!(applied, vec![PathBuf::from("/lib")]);
    assert!(side_effects.banners().is_empty());
}

#[test]
fn partial_scan_applies_tracks_and_reports_skipped() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner {
        items: vec![
            Ok(track(1, "Alpha")),
            Err(ScanError::UnsupportedFormat("junk".into())),
            Ok(track(2, "Beta")),
        ],
    });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        Arc::new(PickState::new()),
        side_effects.clone(),
    );
    wait_for_dispatches(&dispatcher, 2);
    dispatcher.flush();

    let applied = side_effects.applied();
    assert_eq!(applied.len(), 1, "exactly one apply_library");
    assert_eq!(applied[0].1.len(), 2, "both readable tracks are loaded");
    assert_eq!(applied[0].2, 1, "one file reported as skipped");
    assert!(
        side_effects.banners().is_empty(),
        "no banner on partial success"
    );
}

#[test]
fn empty_folder_applies_empty_library() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner { items: vec![] });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        Arc::new(PickState::new()),
        side_effects.clone(),
    );
    wait_for_dispatches(&dispatcher, 2);
    dispatcher.flush();

    let applied = side_effects.applied();
    assert_eq!(applied.len(), 1);
    assert!(applied[0].1.is_empty());
    assert_eq!(applied[0].2, 0);
}

#[test]
fn tracks_arrive_sorted() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner {
        items: vec![
            Ok(track_at(1, "/lib/b", 1, 1)),
            Ok(track_at(2, "/lib/a", 2, 1)),
            Ok(track_at(3, "/lib/a", 1, 2)),
            Ok(track_at(4, "/lib/a", 1, 1)),
        ],
    });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        Arc::new(PickState::new()),
        side_effects.clone(),
    );
    wait_for_dispatches(&dispatcher, 2);
    dispatcher.flush();

    let ids: Vec<u64> = side_effects.applied()[0].1.iter().map(|t| t.id.0).collect();
    assert_eq!(ids, vec![4, 3, 2, 1]);
}

#[test]
fn progress_starts_at_zero_and_steps_by_250() {
    let picker = FakeFolderPicker::new(Some("/lib".into()));
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FakeScanner {
        items: (0..600).map(|i| Ok(track(i, "t"))).collect(),
    });
    let dispatcher = Arc::new(SpyDispatcher::default());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        picker,
        scanner,
        dispatcher.clone(),
        Arc::new(PickState::new()),
        side_effects.clone(),
    );
    // Progress 0, 250 and 500, then the result.
    wait_for_dispatches(&dispatcher, 4);
    dispatcher.flush();

    assert_eq!(side_effects.progress(), vec![0, 250, 500]);
    assert_eq!(side_effects.applied().len(), 1);
}

#[test]
fn cancel_during_scan_keeps_running_scan() {
    let (scanner_a, started_a, go_a) = waiting_scanner(vec![track(1, "a")]);
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        FakeFolderPicker::new(Some("/a".into())),
        scanner_a.clone(),
        dispatcher.clone(),
        pick_state.clone(),
        side_effects.clone(),
    );
    started_a.recv_timeout(WAIT).unwrap();

    // The user opens the picker again and cancels it.
    on_pick_library(
        FakeFolderPicker::new(None),
        scanner_a,
        dispatcher.clone(),
        pick_state,
        side_effects.clone(),
    );
    std::thread::sleep(Duration::from_millis(50));
    go_a.send(()).unwrap();
    // Progress 0, then A's result.
    wait_for_dispatches(&dispatcher, 2);
    dispatcher.flush();

    assert_eq!(side_effects.applied_paths(), vec![PathBuf::from("/a")]);
}

/// Picks A then B, where A's folder is chosen first and its scan waits.
/// A holds 250 tracks, so it would report progress 0 and 250; B holds one
/// and reports 0. Returns once both workers have dispatched everything.
fn pick_a_then_b() -> Arc<RecordingSideEffects> {
    let (scanner_a, started_a, go_a) = waiting_scanner((1..=250).map(|i| track(i, "a")).collect());
    let (scanner_b, started_b, go_b) = waiting_scanner(vec![track(1000, "b")]);
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let side_effects = Arc::new(RecordingSideEffects::default());

    on_pick_library(
        FakeFolderPicker::new(Some("/a".into())),
        scanner_a,
        dispatcher.clone(),
        pick_state.clone(),
        side_effects.clone(),
    );
    started_a.recv_timeout(WAIT).unwrap();
    on_pick_library(
        FakeFolderPicker::new(Some("/b".into())),
        scanner_b,
        dispatcher.clone(),
        pick_state,
        side_effects.clone(),
    );
    started_b.recv_timeout(WAIT).unwrap();

    go_a.send(()).unwrap();
    go_b.send(()).unwrap();
    // A: progress 0 and 250, then its result. B: progress 0, then its result.
    wait_for_dispatches(&dispatcher, 5);
    dispatcher.flush();
    side_effects
}

#[test]
fn later_chosen_folder_wins() {
    let side_effects = pick_a_then_b();
    assert_eq!(side_effects.applied_paths(), vec![PathBuf::from("/b")]);
}

#[test]
fn superseded_scan_progress_dropped() {
    let side_effects = pick_a_then_b();
    assert_eq!(
        side_effects.progress(),
        vec![0],
        "only B's progress reaches the UI, not A's 0 or 250"
    );
}

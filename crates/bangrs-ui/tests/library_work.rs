use bangrs_core::{AudioFormat, Change, Library, Track, TrackId};
use bangrs_scan::cover::Covers;
use bangrs_scan::{FakeScanner, Found, ScanError, Scanner, Stamp, Store, Walk};
use bangrs_ui::dispatcher::{Dispatcher, SpyDispatcher};
use bangrs_ui::library_work::{self, LibraryWork};
use bangrs_ui::pick_state::PickState;
use bangrs_ui::picker::FolderPicker;
use bangrs_ui::side_effects::UiSideEffects;
use camino::Utf8PathBuf;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
    updates: Vec<(Vec<Track>, usize, Change)>,
    said: Vec<String>,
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

    fn updates(&self) -> Vec<(Vec<Track>, usize, Change)> {
        self.inner.lock().unwrap().updates.clone()
    }

    fn said(&self) -> Vec<String> {
        self.inner.lock().unwrap().said.clone()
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

    fn update_library(&self, _path: PathBuf, tracks: Vec<Track>, skipped: usize, change: Change) {
        let update = (tracks, skipped, change);
        self.inner.lock().unwrap().updates.push(update);
    }

    fn say(&self, status: String) {
        self.inner.lock().unwrap().said.push(status);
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

/// The pick with nowhere to save, so every pick is a first scan.
fn on_pick_library(
    picker: Arc<dyn FolderPicker>,
    scanner: Arc<dyn Scanner>,
    dispatcher: Arc<dyn Dispatcher>,
    pick_state: Arc<PickState>,
    side_effects: Arc<dyn UiSideEffects>,
) {
    let work = LibraryWork {
        scanner,
        store: Arc::new(Store::default()),
        dispatcher,
        pick_state,
        side_effects,
    };
    library_work::on_pick_library(picker, work);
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
        year: None,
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
/// A holds 250 tracks, so it would report progress 250 if it weren't
/// replaced. Returns once both workers have dispatched everything.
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
    // A: progress 0, then it stops. B: progress 0, then its result.
    wait_for_dispatches(&dispatcher, 3);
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

// ----- Saved libraries -----

#[derive(Clone, Copy)]
enum Health {
    Good,
    Damaged,
    /// The drive goes away while the file is read.
    Unplugged,
}

#[derive(Clone, Copy)]
struct DiskFile {
    name: &'static str,
    title: &'static str,
    stamp: u64,
    health: Health,
}

fn good(name: &'static str, title: &'static str, stamp: u64) -> DiskFile {
    DiskFile {
        name,
        title,
        stamp,
        health: Health::Good,
    }
}

/// A music folder `/m` that can change, and that notes each file opened.
struct Disk {
    files: Mutex<Vec<DiskFile>>,
    opened: Mutex<Vec<String>>,
    next: AtomicU64,
}

impl Disk {
    fn set(&self, files: &[DiskFile]) {
        *self.files.lock().unwrap() = files.to_vec();
    }

    /// The files opened since the last call.
    fn opened(&self) -> Vec<String> {
        std::mem::take(&mut self.opened.lock().unwrap())
    }
}

impl Scanner for Disk {
    fn walk(&self, root: &Path) -> Walk {
        let files = self
            .files
            .lock()
            .unwrap()
            .iter()
            .map(|f| Found {
                file: root.join(f.name),
                path: Utf8PathBuf::from(format!("/m/{}", f.name)),
                stamp: Stamp {
                    size: f.stamp,
                    modified: f.stamp,
                },
            })
            .collect();
        Walk {
            files,
            ..Walk::default()
        }
    }

    fn read(
        &self,
        found: &Found,
        known: Option<TrackId>,
        _covers: &mut Covers,
    ) -> Result<Track, ScanError> {
        let name = found.path.file_name().unwrap();
        self.opened.lock().unwrap().push(name.into());
        let files = self.files.lock().unwrap().clone();
        let file = files.iter().find(|f| f.name == name).unwrap();
        match file.health {
            Health::Good => Ok(Track {
                id: known.unwrap_or_else(|| self.next_id()),
                path: found.path.clone(),
                ..track(0, file.title)
            }),
            Health::Damaged => Err(ScanError::UnsupportedFormat("damaged".into())),
            Health::Unplugged => Err(ScanError::TagRead {
                path: found.path.clone(),
                source: io::Error::from(io::ErrorKind::NotFound).into(),
            }),
        }
    }

    fn next_id(&self) -> TrackId {
        TrackId(self.next.fetch_add(1, Ordering::SeqCst))
    }
}

fn store_in(dir: &Path) -> Arc<Store> {
    Arc::new(Store {
        cache: Some(dir.join("cache")),
        last: Some(dir.join("last-library")),
    })
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct Rig {
    disk: Arc<Disk>,
    dispatcher: Arc<SpyDispatcher>,
    fx: Arc<RecordingSideEffects>,
    work: LibraryWork,
    _dir: tempfile::TempDir,
}

impl Rig {
    fn new(files: &[DiskFile]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let disk = Arc::new(Disk {
            files: Mutex::new(files.to_vec()),
            opened: Mutex::default(),
            next: AtomicU64::new(100),
        });
        let dispatcher = Arc::new(SpyDispatcher::default());
        let fx = Arc::new(RecordingSideEffects::default());
        let work = LibraryWork {
            scanner: disk.clone(),
            store: store_in(dir.path()),
            dispatcher: dispatcher.clone(),
            pick_state: Arc::new(PickState::new()),
            side_effects: fx.clone(),
        };
        Self {
            disk,
            dispatcher,
            fx,
            work,
            _dir: dir,
        }
    }

    /// Run everything the workers send until they have ended. Workers and
    /// their messages hold the disk; only the rig's two holds are left.
    fn finish(&self) {
        wait_until("the workers end", || {
            self.dispatcher.flush();
            Arc::strong_count(&self.disk) == 2
        });
    }

    /// Pick `/m`, then forget which files that opened.
    fn pick(&self) {
        let picker = FakeFolderPicker::new(Some("/m".into()));
        library_work::on_pick_library(picker, self.work.clone());
        self.finish();
        self.disk.opened();
    }

    fn launch(&self) {
        library_work::open_last(self.work.clone());
        self.finish();
    }

    fn rescan(&self, tracks: Vec<Track>) {
        let library = Arc::new(Library::new(tracks));
        library_work::rescan(self.work.clone(), "/m".into(), library);
        self.finish();
    }
}

fn titles(tracks: &[Track]) -> Vec<&str> {
    tracks.iter().map(|t| t.title.as_str()).collect()
}

fn track_ids(tracks: &[Track]) -> Vec<TrackId> {
    tracks.iter().map(|t| t.id).collect()
}

fn a_and_b() -> [DiskFile; 2] {
    [good("a.mp3", "A", 1), good("b.mp3", "B", 1)]
}

#[test]
fn launch_opens_the_last_library() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    rig.launch();
    let applied = rig.fx.applied();
    assert_eq!(applied.len(), 2, "the pick, then the launch");
    assert_eq!(applied[1].0, PathBuf::from("/m"));
    assert_eq!(titles(&applied[1].1), ["A", "B"]);
}

#[test]
fn launch_without_a_last_library_does_nothing() {
    let rig = Rig::new(&a_and_b());
    rig.launch();
    assert!(rig.fx.applied().is_empty());
    assert!(rig.fx.progress().is_empty());
    assert!(rig.disk.opened().is_empty());
}

#[test]
fn an_unchanged_library_opens_no_files() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    rig.launch();
    assert_eq!(rig.fx.applied().len(), 2);
    assert_eq!(rig.disk.opened(), Vec::<String>::new());
    assert!(rig.fx.updates().is_empty());
}

#[test]
fn a_changed_file_keeps_its_id() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    rig.disk
        .set(&[good("a.mp3", "A", 1), good("b.mp3", "B2", 2)]);
    rig.launch();
    assert_eq!(rig.disk.opened(), ["b.mp3"]);
    let (tracks, _, change) = rig.fx.updates().remove(0);
    assert_eq!(titles(&tracks), ["A", "B2"]);
    assert_eq!(track_ids(&tracks), track_ids(&rig.fx.applied()[1].1));
    let updated = Change {
        updated: 1,
        ..Change::default()
    };
    assert_eq!(change, updated);
}

#[test]
fn an_unavailable_folder_keeps_the_library() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    rig.disk.set(&[]);
    rig.launch();
    let said = "2 tracks. The music folder can't be read";
    assert_eq!(rig.fx.said(), [said]);
    assert!(rig.fx.updates().is_empty());
    rig.disk.set(&a_and_b());
    rig.launch();
    assert!(rig.disk.opened().is_empty(), "the saved library is intact");
}

#[test]
fn a_track_that_stops_reading_is_kept() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    let broken = DiskFile {
        health: Health::Damaged,
        ..good("b.mp3", "B", 2)
    };
    rig.disk.set(&[good("a.mp3", "A", 1), broken]);
    rig.launch();
    let (tracks, skipped, _) = rig.fx.updates().remove(0);
    assert_eq!(titles(&tracks), ["A", "B"]);
    assert_eq!(skipped, 0);
    rig.disk.opened();
    rig.launch();
    assert_eq!(rig.disk.opened(), ["b.mp3"], "tried again");
}

#[test]
fn files_lost_to_a_disk_error_are_tried_again() {
    let unplugged = DiskFile {
        health: Health::Unplugged,
        ..good("b.mp3", "B", 1)
    };
    let rig = Rig::new(&[good("a.mp3", "A", 1), unplugged]);
    rig.pick();
    assert_eq!(rig.fx.applied()[0].2, 1, "one file skipped");
    // Back again, with the same size and date.
    rig.disk.set(&a_and_b());
    rig.launch();
    assert_eq!(rig.disk.opened(), ["b.mp3"]);
    let (tracks, skipped, change) = rig.fx.updates().remove(0);
    assert_eq!(titles(&tracks), ["A", "B"]);
    assert_eq!((skipped, change.added), (0, 1));
}

#[test]
fn rescan_reads_every_file() {
    let rig = Rig::new(&a_and_b());
    rig.pick();
    let tracks = rig.fx.applied()[0].1.clone();
    rig.rescan(tracks.clone());
    assert_eq!(rig.disk.opened(), ["a.mp3", "b.mp3"]);
    let (after, _, change) = rig.fx.updates().remove(0);
    assert_eq!(track_ids(&after), track_ids(&tracks));
    assert_eq!(change, Change::default());
}

#[test]
fn rescan_of_an_empty_library_ends() {
    let rig = Rig::new(&[]);
    rig.rescan(vec![]);
    assert_eq!(rig.fx.progress(), [0]);
    assert_eq!(rig.fx.updates().len(), 1, "replaces the progress line");
}

#[test]
fn a_replaced_scan_stops_and_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = store_in(dir.path());
    let (scanner_a, started_a, go_a) = waiting_scanner(vec![track(1, "a")]);
    let (scanner_b, started_b, go_b) = waiting_scanner(vec![track(2, "b")]);
    let dispatcher = Arc::new(SpyDispatcher::default());
    let pick_state = Arc::new(PickState::new());
    let pick = |root: &str, scanner: Arc<WaitingScanner>| {
        let work = LibraryWork {
            scanner,
            store: store.clone(),
            dispatcher: dispatcher.clone(),
            pick_state: pick_state.clone(),
            side_effects: Arc::new(RecordingSideEffects::default()),
        };
        let picker = FakeFolderPicker::new(Some(root.into()));
        library_work::on_pick_library(picker, work);
    };
    pick("/a", scanner_a.clone());
    started_a.recv_timeout(WAIT).unwrap();
    pick("/b", scanner_b.clone());
    started_b.recv_timeout(WAIT).unwrap();
    go_a.send(()).unwrap();
    go_b.send(()).unwrap();
    wait_until("both workers end", || {
        dispatcher.flush();
        Arc::strong_count(&scanner_a) == 1 && Arc::strong_count(&scanner_b) == 1
    });

    let saved = |root: &str| {
        let ids = FakeScanner { items: vec![] };
        let mut covers = Covers::new();
        store.load(Path::new(root), &ids, &mut covers).is_some()
    };
    assert!(saved("/b"));
    assert!(!saved("/a"));
    assert_eq!(store.last(), Some(PathBuf::from("/b")));
}

#[test]
fn a_scan_where_all_files_fail_is_not_saved() {
    let damaged = DiskFile {
        health: Health::Damaged,
        ..good("a.mp3", "A", 1)
    };
    let rig = Rig::new(&[damaged]);
    rig.pick();
    assert_eq!(rig.fx.banners().len(), 1);
    assert_eq!(rig.work.store.last(), None);
    rig.pick();
    assert_eq!(rig.fx.banners().len(), 2, "scanned again, not loaded");
}

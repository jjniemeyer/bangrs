//! The library's worker threads: Pick Library, Rescan, and the last
//! library at launch. Each takes a sequence number, so the latest one wins
//! and an older one stops at its next file.

use crate::dispatcher::Dispatcher;
use crate::pick_state::PickState;
use crate::picker::FolderPicker;
use crate::side_effects::UiSideEffects;
use bangrs_core::{Change, Library, Track, scan_summary, sort_tracks};
use bangrs_scan::cover::Covers;
use bangrs_scan::plan::{Step, plan};
use bangrs_scan::{Entry, Found, ScanError, Scanner, Stamp, Store};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Report progress every this many files.
pub const PROGRESS_EVERY: usize = 250;

/// What the worker threads share.
#[derive(Clone)]
pub struct LibraryWork {
    pub scanner: Arc<dyn Scanner>,
    pub store: Arc<Store>,
    pub dispatcher: Arc<dyn Dispatcher>,
    pub pick_state: Arc<PickState>,
    pub side_effects: Arc<dyn UiSideEffects>,
}

/// Ask for a folder and open it. A cancelled dialog never stops running
/// work, because the number is taken after it.
pub fn on_pick_library(picker: Arc<dyn FolderPicker>, work: LibraryWork) {
    std::thread::spawn(move || {
        if let Some(root) = picker.pick_folder() {
            open(&work, &root);
        }
    });
}

/// Open the last library, if there is one.
pub fn open_last(work: LibraryWork) {
    std::thread::spawn(move || {
        if let Some(root) = work.store.last() {
            open(&work, &root);
        }
    });
}

/// Read every file of the open library again.
pub fn rescan(work: LibraryWork, root: PathBuf, library: Arc<Library>) {
    std::thread::spawn(move || {
        let seq = work.start();
        let known = library
            .iter()
            .map(|t| Entry {
                path: t.path.clone(),
                stamp: Stamp::default(),
                track: Some(t.clone()),
            })
            .collect();
        work.progress(seq, 0);
        update(&work, seq, &root, known, Covers::new(), true);
    });
}

fn open(work: &LibraryWork, root: &Path) {
    let seq = work.start();
    let mut covers = Covers::new();
    let saved = work.store.load(root, work.scanner.as_ref(), &mut covers);
    match saved {
        Some(known) => {
            work.apply(seq, root, &known);
            work.remember(seq, root);
            update(work, seq, root, known, covers, false);
        }
        None => first_scan(work, seq, root, covers),
    }
}

fn first_scan(work: &LibraryWork, seq: u64, root: &Path, mut covers: Covers) {
    work.progress(seq, 0);
    let files = work.scanner.walk(root).files;
    let steps = files.into_iter().map(|f| Step::Read(f, None)).collect();
    let Some(done) = carry_out(work, seq, steps, &mut covers) else {
        return;
    };
    let any = done.entries.iter().any(|e| e.track.is_some());
    match (any, done.first_err) {
        (false, Some(e)) => work.on_window(seq, move |fx| {
            fx.set_banner(format!("Library scan failed: {e}"));
        }),
        (any, _) => {
            work.apply(seq, root, &done.entries);
            if any {
                work.remember(seq, root);
                work.save(seq, root, &done.entries, &covers);
            }
        }
    }
}

/// Bring a known library up to date, reading only what changed, or
/// everything with `reread`.
fn update(
    work: &LibraryWork,
    seq: u64,
    root: &Path,
    known: Vec<Entry>,
    mut covers: Covers,
    reread: bool,
) {
    let loaded = known.iter().filter(|e| e.track.is_some()).count();
    let Some(plan) = plan(known, work.scanner.walk(root), reread) else {
        let count = scan_summary(loaded, 0);
        return work.on_window(seq, move |fx| {
            fx.say(format!("{count}. The music folder can't be read"));
        });
    };
    if plan.unchanged && !reread {
        return;
    }
    let removed = Change {
        removed: plan.removed,
        ..Change::default()
    };
    let Some(done) = carry_out(work, seq, plan.steps, &mut covers) else {
        return;
    };
    let (tracks, skipped) = tracks_of(&done.entries);
    let (path, change) = (root.to_path_buf(), done.change + removed);
    work.on_window(seq, move |fx| {
        fx.update_library(path, tracks, skipped, change);
    });
    work.save(seq, root, &done.entries, &covers);
}

struct Done {
    entries: Vec<Entry>,
    change: Change,
    first_err: Option<ScanError>,
}

/// Read what the steps ask for. `None` if newer work took over.
fn carry_out(work: &LibraryWork, seq: u64, steps: Vec<Step>, covers: &mut Covers) -> Option<Done> {
    let mut first_err = None;
    let mut reads = 0;
    let (entries, change) = steps
        .into_iter()
        .take_while(|_| work.is_current(seq))
        .map(|step| match step {
            Step::Keep(entry) => (entry, Change::default()),
            Step::Read(found, old) => {
                let id = old.as_ref().map(|t| t.id);
                let new = work.scanner.read(&found, id, covers);
                reads += 1;
                if reads % PROGRESS_EVERY == 0 {
                    work.progress(seq, reads);
                }
                read_entry(found, old, new, &mut first_err)
            }
        })
        .fold(
            (Vec::new(), Change::default()),
            |(mut entries, sum), (entry, change)| {
                entries.push(entry);
                (entries, sum + change)
            },
        );
    work.is_current(seq).then_some(Done {
        entries,
        change,
        first_err,
    })
}

/// The entry for a file just read. It is tried again at the next check if
/// the disk failed, or if it could be read before. In the second case it
/// also keeps its old track.
fn read_entry(
    found: Found,
    old: Option<Track>,
    new: Result<Track, ScanError>,
    first_err: &mut Option<ScanError>,
) -> (Entry, Change) {
    let change = Change::of(old.as_ref(), new.as_ref().ok());
    let (stamp, track) = match new {
        Ok(track) => (found.stamp, Some(track)),
        Err(e) => {
            let stamp = match old.is_some() || e.is_disk_error() {
                true => Stamp::default(),
                false => found.stamp,
            };
            first_err.get_or_insert(e);
            (stamp, old)
        }
    };
    let entry = Entry {
        path: found.path,
        stamp,
        track,
    };
    (entry, change)
}

/// The tracks in browser order, and how many files have none.
fn tracks_of(entries: &[Entry]) -> (Vec<Track>, usize) {
    let mut tracks: Vec<Track> = entries.iter().filter_map(|e| e.track.clone()).collect();
    sort_tracks(&mut tracks);
    let skipped = entries.len() - tracks.len();
    (tracks, skipped)
}

impl LibraryWork {
    fn start(&self) -> u64 {
        self.pick_state.next() + 1
    }

    fn is_current(&self, seq: u64) -> bool {
        self.pick_state.current() == seq
    }

    /// Run `f` on the UI thread, unless newer work has started by then.
    fn on_window(&self, seq: u64, f: impl FnOnce(&dyn UiSideEffects) + Send + 'static) {
        let work = self.clone();
        self.dispatcher.dispatch(Box::new(move || {
            if work.is_current(seq) {
                f(work.side_effects.as_ref());
            }
        }));
    }

    fn progress(&self, seq: u64, files: usize) {
        self.on_window(seq, move |fx| fx.scan_progress(files));
    }

    fn apply(&self, seq: u64, root: &Path, entries: &[Entry]) {
        let (path, (tracks, skipped)) = (root.to_path_buf(), tracks_of(entries));
        self.on_window(seq, move |fx| fx.apply_library(path, tracks, skipped));
    }

    fn save(&self, seq: u64, root: &Path, entries: &[Entry], covers: &Covers) {
        if self.is_current(seq)
            && let Err(e) = self.store.save(root, entries, covers)
        {
            tracing::warn!("couldn't save the library: {e}");
        }
    }

    fn remember(&self, seq: u64, root: &Path) {
        if self.is_current(seq)
            && let Err(e) = self.store.remember(root)
        {
            tracing::warn!("couldn't remember the library: {e}");
        }
    }
}

//! Worker-thread orchestration for the Pick Library button.
//!
//! `on_pick_library` is the entry point: it spawns a worker thread that
//! invokes the picker, runs the scanner, and dispatches UI-thread closures:
//! progress counts while the scan runs, then either the library (some
//! tracks read, or no files at all) or an error banner (only failures).
//! The supersession check via `PickState` drops progress and results from
//! a scan whose folder was chosen before a newer one.

use crate::dispatcher::Dispatcher;
use crate::pick_state::PickState;
use crate::picker::FolderPicker;
use crate::side_effects::UiSideEffects;
use bangrs_core::{Library, Track, sort_tracks};
use bangrs_scan::{ScanError, Scanner, Store};
use std::path::PathBuf;
use std::sync::Arc;

/// What the worker threads share.
#[derive(Clone)]
pub struct LibraryWork {
    pub scanner: Arc<dyn Scanner>,
    pub store: Arc<Store>,
    pub dispatcher: Arc<dyn Dispatcher>,
    pub pick_state: Arc<PickState>,
    pub side_effects: Arc<dyn UiSideEffects>,
}

/// Stub.
pub fn open_last(_work: LibraryWork) {}

/// Stub.
pub fn rescan(_work: LibraryWork, _root: PathBuf, _library: Arc<Library>) {}

/// The worker dispatches a progress count every this many files.
pub const PROGRESS_EVERY: usize = 250;

/// Tracks read, files that failed, and the first failure.
type Scanned = (Vec<Track>, usize, Option<ScanError>);

fn tally((mut ok, failed, first): Scanned, item: Result<Track, ScanError>) -> Scanned {
    match item {
        Ok(track) => {
            ok.push(track);
            (ok, failed, first)
        }
        Err(e) => (ok, failed + 1, first.or(Some(e))),
    }
}

/// Spawn a worker thread to run the pick + scan + dispatch pipeline.
///
/// Returns immediately. The sequence number is taken only once the picker
/// returns a folder, so a cancelled dialog never supersedes a running
/// scan, and the folder chosen last wins.
pub fn on_pick_library(picker: Arc<dyn FolderPicker>, work: LibraryWork) {
    let LibraryWork {
        scanner,
        dispatcher,
        pick_state,
        side_effects,
        ..
    } = work;
    std::thread::spawn(move || {
        let Some(path) = picker.pick_folder() else {
            return;
        };
        let my_seq = pick_state.next() + 1;

        let progress = |files_seen: usize| {
            let (state, fx) = (pick_state.clone(), side_effects.clone());
            dispatcher.dispatch(Box::new(move || {
                if state.current() == my_seq {
                    fx.scan_progress(files_seen);
                }
            }));
        };

        progress(0);
        let (mut tracks, skipped, first_err) = scanner
            .scan(&path)
            .enumerate()
            .inspect(|(i, _)| {
                if (i + 1) % PROGRESS_EVERY == 0 {
                    progress(i + 1);
                }
            })
            .map(|(_, item)| item)
            .fold((Vec::new(), 0, None), tally);
        sort_tracks(&mut tracks);

        dispatcher.dispatch(Box::new(move || {
            if pick_state.current() != my_seq {
                return;
            }
            match (tracks.is_empty(), first_err) {
                (true, Some(e)) => side_effects.set_banner(format!("Library scan failed: {e}")),
                _ => side_effects.apply_library(path, tracks, skipped),
            }
        }));
    });
}

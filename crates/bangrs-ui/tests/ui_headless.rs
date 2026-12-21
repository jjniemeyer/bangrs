//! Headless tests on the real `MainWindow`, using Slint's testing backend.
//! Rows and buttons are found by their accessible label, which needs the
//! debug info `build.rs` turns on for debug builds.
#![cfg(debug_assertions)]

use bangrs_audio::Command;
use bangrs_core::{AudioFormat, Track, TrackId, ViewModel};
use bangrs_ui::handlers::{ActivationHandler, SelectionHandler};
use bangrs_ui::side_effects::{EngineLink, MainSideEffects, UiSideEffects};
use bangrs_ui::{MainWindow, PlayerHandle, TrackListModel};
use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use std::sync::{Arc, Mutex, atomic::AtomicU64, mpsc};
use std::time::Duration;

type Handlers = Arc<Mutex<Option<(SelectionHandler, ActivationHandler)>>>;

fn tr(id: u64, title: &str) -> Track {
    Track {
        id: TrackId(id),
        path: format!("/x/{id}").into(),
        title: title.into(),
        artist: None,
        album: None,
        duration: Duration::from_secs(1),
        sample_rate: 48_000,
        channels: 2,
        replay_gain_db: None,
        disc: None,
        track_number: None,
        album_artist: None,
        format: AudioFormat::MP3,
    }
}

fn album(first_id: u64, prefix: &str) -> Vec<Track> {
    (0..3)
        .map(|i| tr(first_id + i, &format!("{prefix}{i}")))
        .collect()
}

/// The real window and side effects, wired as `main.rs` wires them, with
/// a test `PlayerHandle` whose commands land in `commands`.
struct Harness {
    window: MainWindow,
    fx: MainSideEffects,
    selections: Arc<Mutex<Vec<i32>>>,
    commands: mpsc::Receiver<Command>,
}

impl Harness {
    fn new() -> Self {
        // Errors only if a platform is already set, which is fine.
        let _ = std::panic::catch_unwind(i_slint_backend_testing::init_no_event_loop);
        let window = MainWindow::new().unwrap();
        window.set_tracks(slint::ModelRc::from(TrackListModel::new()));
        window.show().unwrap();

        let (cmd_tx, commands) = mpsc::sync_channel(32);
        let (_ev_tx, ev_rx) = crossbeam_channel::bounded(4);
        let link = Arc::new(Mutex::new(EngineLink {
            handle: PlayerHandle::new(cmd_tx, Arc::new(AtomicU64::new(0))),
            ev_rx,
            track_ids: vec![],
        }));
        let handlers: Handlers = Arc::new(Mutex::new(None));
        let selected_row = Arc::new(Mutex::new(-1));
        let selections = Arc::new(Mutex::new(vec![]));

        let (sel, log) = (selected_row.clone(), selections.clone());
        window.on_selection_changed(move |i| {
            *sel.lock().unwrap() = i;
            log.lock().unwrap().push(i);
        });
        // Play as main.rs wires it: the selected row's track, else resume.
        let (l, sel) = (link.clone(), selected_row.clone());
        window.on_play_clicked(move || {
            let guard = l.lock().unwrap();
            let row = *sel.lock().unwrap();
            let id = usize::try_from(row)
                .ok()
                .and_then(|r| guard.track_ids.get(r).copied());
            let _ = match id {
                Some(id) => guard.handle.play(id),
                None => guard.handle.resume(),
            };
        });
        let h = handlers.clone();
        window.on_track_activated(move |i| {
            h.lock()
                .unwrap()
                .iter()
                .for_each(|(_, activate)| activate(i));
        });

        let fx = MainSideEffects {
            link,
            vm: Arc::new(Mutex::new(ViewModel::default())),
            handlers,
            selected_row,
            window_weak: window.as_weak(),
        };
        Self {
            window,
            fx,
            selections,
            commands,
        }
    }

    fn click(&self, label: &str) {
        let found: Vec<_> = ElementHandle::find_by_accessible_label(&self.window, label).collect();
        assert!(!found.is_empty(), "no element labelled {label:?}");
        found[0].invoke_accessible_default_action();
    }

    /// Ids of every `Command::Play` sent since the last call.
    fn plays(&self) -> Vec<u64> {
        self.commands
            .try_iter()
            .filter_map(|c| match c {
                Command::Play(TrackId(id)) => Some(id),
                _ => None,
            })
            .collect()
    }

    fn rust_selected_row(&self) -> i32 {
        *self.fx.selected_row.lock().unwrap()
    }

    /// Load album A, select its row 1, then swap to album B.
    fn select_then_swap(&self) {
        self.fx.apply_library("/a".into(), album(0, "a"), 0);
        self.click("a1");
        self.fx.apply_library("/b".into(), album(10, "b"), 0);
        self.plays();
    }
}

#[test]
fn swap_clears_window_selection() {
    let h = Harness::new();
    h.select_then_swap();
    assert_eq!(h.window.get_selected_row(), -1);
    assert_eq!(h.rust_selected_row(), -1);
}

#[test]
fn play_after_swap_without_selection_sends_nothing() {
    let h = Harness::new();
    h.select_then_swap();
    h.click("Play");
    assert_eq!(h.plays(), Vec::<u64>::new());
}

#[test]
fn same_row_index_after_swap_selects() {
    let h = Harness::new();
    h.select_then_swap();
    h.click("b1");
    assert_eq!(
        *h.selections.lock().unwrap(),
        vec![1, 1],
        "clicking the old index fires selection-changed again"
    );
    h.click("Play");
    assert_eq!(h.plays(), vec![11]);
}

#[test]
fn different_row_after_swap_selects() {
    let h = Harness::new();
    h.select_then_swap();
    h.click("b2");
    assert_eq!(h.selections.lock().unwrap().last(), Some(&2));
    h.click("Play");
    assert_eq!(h.plays(), vec![12]);
}

#[test]
fn status_shows_progress_then_summary() {
    let h = Harness::new();
    h.fx.scan_progress(250);
    assert_eq!(h.window.get_status(), "Scanning\u{2026} 250 files");
    h.fx.apply_library("/a".into(), album(0, "a")[..2].to_vec(), 1);
    assert_eq!(h.window.get_status(), "2 tracks, 1 files skipped");
}

//! Headless tests on the real `MainWindow`, using Slint's testing backend.
//! Rows and buttons are found by their accessible label, which needs the
//! debug info `build.rs` turns on for debug builds.
#![cfg(debug_assertions)]

use bangrs_audio::Command;
use bangrs_core::{AudioFormat, Event, Track, TrackId, ViewModel};
use bangrs_ui::side_effects::{EngineLink, MainSideEffects, UiSideEffects};
use bangrs_ui::{MainWindow, PlayerHandle, TrackListModel, wire_window};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, Model};
use std::sync::{Arc, Mutex, atomic::AtomicU64, mpsc};
use std::time::Duration;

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

/// Track `id` titled `title`, in `/m/{dir}`, by `artist` on the album
/// named after the folder's last part, numbered `n`. Its row reads
/// "{artist} — {title}".
fn at(id: u64, dir: &str, artist: &str, title: &str, n: u32) -> Track {
    let album = dir.rsplit('/').next().unwrap_or(dir);
    Track {
        path: format!("/m/{dir}/{id}.mp3").into(),
        artist: Some(artist.into()),
        album: Some(album.into()),
        disc: Some(1),
        track_number: Some(n),
        ..tr(id, title)
    }
}

/// `/m/Cream/Fresh` (f1), `/m/Cream/Gears` (g1, g2), `/m/Zappa/Sheik`
/// (s1), in that order, so library row 1 is g1.
fn shelf() -> Vec<Track> {
    vec![
        at(1, "Cream/Fresh", "Cream", "f1", 1),
        at(2, "Cream/Gears", "Cream", "g1", 1),
        at(3, "Cream/Gears", "Cream", "g2", 2),
        at(4, "Zappa/Sheik", "Zappa", "s1", 1),
    ]
}

/// One album in `/m/X`: two MP3 tracks (21, 22) and three Vorbis tracks
/// (23, 24, 25) side by side.
fn two_formats() -> Vec<Track> {
    [(21, "m1", 1), (22, "m2", 2)]
        .into_iter()
        .map(|(id, title, n)| at(id, "X", "A", title, n))
        .chain(
            [(23, "v1", 1), (24, "v2", 2), (25, "v3", 3)]
                .into_iter()
                .map(|(id, title, n)| Track {
                    format: AudioFormat::VORBIS,
                    ..at(id, "X", "A", title, n)
                }),
        )
        .collect()
}

/// The real window and side effects, wired by `wire_window` as `main.rs`
/// wires them, with a test `PlayerHandle` whose commands land in
/// `commands`.
struct Harness {
    window: MainWindow,
    fx: Arc<MainSideEffects>,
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
        let fx = Arc::new(MainSideEffects {
            link,
            vm: Arc::new(Mutex::new(ViewModel::default())),
            handlers: Arc::new(Mutex::new(None)),
            window_weak: window.as_weak(),
        });
        wire_window(&window, fx.clone());
        Self {
            window,
            fx,
            commands,
        }
    }

    fn find(&self, label: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.window, label).collect()
    }

    fn click(&self, label: &str) {
        let found = self.find(label);
        assert!(!found.is_empty(), "no element labelled {label:?}");
        found[0].invoke_accessible_default_action();
    }

    /// Every command sent since the last call.
    fn sent(&self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    /// The first track of every play command sent since the last call.
    fn plays(&self) -> Vec<u64> {
        self.sent()
            .into_iter()
            .filter_map(|c| match c {
                Command::Play(TrackId(id)) => Some(id),
                Command::PlayList { tracks, start } => tracks.get(start).map(|t| t.0),
                _ => None,
            })
            .collect()
    }

    fn vm_selected_row(&self) -> i32 {
        self.fx.vm.lock().unwrap().selected_row()
    }

    fn selected(&self) -> Option<u64> {
        self.fx
            .vm
            .lock()
            .unwrap()
            .nav
            .selected
            .map(|TrackId(id)| id)
    }

    /// The entry list's labels, top to bottom.
    fn entries(&self) -> Vec<String> {
        let m = self.window.get_entries();
        (0..m.row_count())
            .filter_map(|i| m.row_data(i))
            .map(|item| item.text.to_string())
            .collect()
    }

    /// The track list's labels, top to bottom.
    fn rows(&self) -> Vec<String> {
        let m = self.window.get_tracks();
        (0..m.row_count())
            .filter_map(|i| m.row_data(i))
            .map(|item| item.text.to_string())
            .collect()
    }

    fn back_enabled(&self) -> Option<bool> {
        self.find("Back")[0].accessible_enabled()
    }

    /// Apply an engine event, as the timer in `main.rs` does.
    fn event(&self, ev: Event) {
        let vm = self.fx.vm.lock().unwrap().clone().apply(&ev);
        bangrs_ui::bind(&self.window, &vm);
        *self.fx.vm.lock().unwrap() = vm;
    }

    /// Load the two-format album, start its Vorbis track 1, and report it
    /// as playing.
    fn play_vorbis(&self) {
        self.fx.apply_library("/m".into(), two_formats(), 0);
        self.click("X");
        self.click("A — v1");
        self.click("Play");
        self.event(Event::PlaybackStarted {
            track_id: TrackId(23),
        });
        self.sent();
    }

    fn load_shelf(&self) {
        self.fx.apply_library("/m".into(), shelf(), 0);
        self.plays();
    }

    /// Load album A, select its row 1, then swap to album B.
    fn select_then_swap(&self) {
        self.fx.apply_library("/a".into(), album(0, "a"), 0);
        self.click("a1");
        self.fx.apply_library("/b".into(), album(10, "b"), 0);
        self.plays();
    }
}

// ----- Slice A -----

#[test]
fn swap_clears_window_selection() {
    let h = Harness::new();
    h.select_then_swap();
    assert_eq!(h.window.get_selected_row(), -1);
    assert_eq!(h.vm_selected_row(), -1);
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
    assert_eq!(h.selected(), Some(11), "the old index selects again");
    h.click("Play");
    assert_eq!(h.plays(), vec![11]);
}

#[test]
fn different_row_after_swap_selects() {
    let h = Harness::new();
    h.select_then_swap();
    h.click("b2");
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

// ----- Slice C: browsing -----

#[test]
fn folders_view_lists_top_folders() {
    let h = Harness::new();
    h.load_shelf();
    assert_eq!(h.entries(), ["Cream", "Zappa/Sheik"]);
    assert_eq!(h.rows(), Vec::<String>::new());
    assert_eq!(h.back_enabled(), Some(false));
}

#[test]
fn opening_a_folder_goes_into_it() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    assert_eq!(h.entries(), ["Fresh", "Gears"]);
    assert_eq!(h.window.get_entry_row(), -1);
    assert_eq!(h.back_enabled(), Some(true));
}

#[test]
fn first_entry_opens_after_going_in() {
    // "Cream" and "Fresh" are both row 0 of their lists.
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Fresh");
    assert_eq!(h.rows(), ["Cream — f1"]);
}

#[test]
fn opening_an_album_lists_its_tracks() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    assert_eq!(h.rows(), ["Cream — g1", "Cream — g2"]);
    assert_eq!(h.window.get_entry_row(), 1);
}

#[test]
fn back_returns_to_the_parent() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Back");
    assert_eq!(h.entries(), ["Cream", "Zappa/Sheik"]);
    assert_eq!(h.rows(), Vec::<String>::new());
    assert_eq!(h.back_enabled(), Some(false));
}

#[test]
fn artists_view_lists_artists_then_albums() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Artists");
    assert_eq!(h.window.get_browse_mode(), 1);
    assert_eq!(h.entries(), ["Cream", "Zappa"]);
    h.click("Zappa");
    assert_eq!(h.entries(), ["Sheik"]);
    h.click("Sheik");
    assert_eq!(h.rows(), ["Zappa — s1"]);
}

#[test]
fn play_sends_the_listed_track() {
    // Row 1 of Gears is g2 (id 3); row 1 of the library is g1 (id 2).
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Cream — g2");
    assert_eq!(h.selected(), Some(3));
    h.click("Play");
    assert_eq!(h.plays(), vec![3]);
}

#[test]
fn selection_follows_the_track_across_albums() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Cream — g2");
    h.click("Fresh");
    assert_eq!(h.window.get_selected_row(), -1, "g2 isn't listed");
    h.click("Play");
    assert_eq!(h.plays(), Vec::<u64>::new());
    h.click("Gears");
    assert_eq!(h.window.get_selected_row(), 1, "g2 is row 1 again");
    h.click("Play");
    assert_eq!(h.plays(), vec![3]);
}

#[test]
fn paused_play_without_highlight_resumes() {
    // Ctrl+Space clears the list's highlight without a callback.
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Cream — g2");
    h.window.set_is_paused(true);
    h.window.set_selected_row(-1);
    h.click("Play");
    let sent = h.sent();
    assert!(sent.contains(&Command::Resume), "sent {sent:?}");
    let plays = |c: &Command| matches!(c, Command::Play(_) | Command::PlayList { .. });
    assert!(!sent.iter().any(plays));
}

// ----- Slice C: formats -----

#[test]
fn format_box_hidden_with_one_format() {
    let h = Harness::new();
    h.load_shelf();
    assert!(h.find("Format").is_empty());
}

#[test]
fn format_box_lists_formats_and_starts_on_the_most_common() {
    let h = Harness::new();
    h.fx.apply_library("/m".into(), two_formats(), 0);
    let combo = h.find("Format");
    assert_eq!(combo.len(), 1);
    assert_eq!(combo[0].accessible_value().as_deref(), Some("Vorbis"));
    let formats: Vec<String> = h
        .window
        .get_formats()
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(formats, ["MP3", "Vorbis"]);
    h.click("X");
    assert_eq!(h.rows(), ["A — v1", "A — v2", "A — v3"]);
}

#[test]
fn choosing_a_format_switches_the_album() {
    let h = Harness::new();
    h.fx.apply_library("/m".into(), two_formats(), 0);
    h.click("X");
    h.window.invoke_format_chosen("MP3".into());
    assert_eq!(h.rows(), ["A — m1", "A — m2"]);
    assert_eq!(h.window.get_format(), "MP3");
    h.click("A — m2");
    h.click("Play");
    assert_eq!(h.plays(), vec![22]);
}

// ----- Slice D: playing an album -----

fn ids(raw: &[u64]) -> Vec<TrackId> {
    raw.iter().copied().map(TrackId).collect()
}

#[test]
fn play_sends_play_list_of_the_shown_tracks() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Cream — g2");
    h.click("Play");
    assert_eq!(
        h.sent(),
        [Command::PlayList {
            tracks: ids(&[2, 3]),
            start: 1,
        }]
    );
}

#[test]
fn play_while_paused_resumes() {
    // The list has moved on to v2 while v1, where it started, is selected.
    let h = Harness::new();
    h.play_vorbis();
    h.event(Event::PlaybackStarted {
        track_id: TrackId(24),
    });
    h.event(Event::PlaybackPaused);
    h.click("Play");
    assert_eq!(h.sent(), [Command::Resume]);
}

#[test]
fn another_row_while_paused_starts_there() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(Event::PlaybackPaused);
    h.click("A — v3");
    h.click("Play");
    assert_eq!(h.plays(), vec![25]);
}

#[test]
fn format_switch_while_playing_sends_set_upcoming() {
    let h = Harness::new();
    h.play_vorbis();
    h.window.invoke_format_chosen("MP3".into());
    assert_eq!(h.sent(), [Command::SetUpcoming(ids(&[22]))]);
    h.window.invoke_format_chosen("Vorbis".into());
    assert_eq!(h.sent(), [Command::SetUpcoming(ids(&[24, 25]))]);
}

#[test]
fn format_switch_while_stopped_sends_nothing() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(Event::PlaybackStopped);
    h.window.invoke_format_chosen("MP3".into());
    assert_eq!(h.sent(), Vec::<Command>::new());
}

#[test]
fn every_track_failing_shows_the_all_failed_banner() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Cream — g1");
    h.click("Play");
    [(2, "bad"), (3, "gone")]
        .into_iter()
        .for_each(|(id, reason)| {
            h.event(Event::TrackFailed {
                track_id: TrackId(id),
                reason: reason.into(),
            })
        });
    assert_eq!(
        h.window.get_error_banner(),
        "All 2 tracks failed. Last: gone"
    );
}

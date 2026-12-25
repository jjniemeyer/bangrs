//! Headless tests on the real `MainWindow`, using Slint's testing backend.
//! Rows and buttons are found by their accessible label, which needs the
//! debug info `build.rs` turns on for debug builds.
#![cfg(debug_assertions)]

use bangrs_audio::{Command, Volume};
use bangrs_core::{AudioFormat, Change, Cover, Event, ReleaseId, Track, TrackId, ViewModel};
use bangrs_ui::artwork::{Artwork, Setting};
use bangrs_ui::side_effects::{EngineLink, MainSideEffects, UiSideEffects};
use bangrs_ui::{MainWindow, PlayerHandle, TrackListModel, restore_settings, wire_window};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, Model};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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
        cover: None,
        release: None,
        year: None,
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
    /// The covers asked for. No worker runs.
    requests: mpsc::Receiver<ReleaseId>,
    /// The files whose years were asked for. No thread runs.
    years: mpsc::Receiver<Vec<(TrackId, camino::Utf8PathBuf)>>,
}

impl Harness {
    fn new() -> Self {
        Self::saving_in(None)
    }

    /// Settings are kept in `dir`, or nowhere.
    fn saving_in(dir: Option<&Path>) -> Self {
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
        let (cover_tx, requests) = mpsc::channel();
        let (years_tx, years) = mpsc::channel();
        let fx = Arc::new(MainSideEffects {
            link,
            vm: Arc::new(Mutex::new(ViewModel::default())),
            handlers: Arc::new(Mutex::new(None)),
            window_weak: window.as_weak(),
            covers: Default::default(),
            artwork: Artwork {
                requests: cover_tx,
                online: Default::default(),
                setting: Setting(None),
            },
            settings: Settings::new(dir),
            years: years_tx,
            volume: Volume::default(),
        });
        wire_window(&window, fx.clone());
        restore_settings(&window, &fx.settings);
        Self {
            window,
            fx,
            commands,
            requests,
            years,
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
            .map(|item| item.label.to_string())
            .collect()
    }

    /// The track list's labels, top to bottom.
    fn rows(&self) -> Vec<String> {
        let m = self.window.get_tracks();
        (0..m.row_count())
            .filter_map(|i| m.row_data(i))
            .map(|item| item.label.to_string())
            .collect()
    }

    fn back_enabled(&self) -> Option<bool> {
        self.find("Back")[0].accessible_enabled()
    }

    /// Apply an engine event, as the timer in `main.rs` does.
    fn event(&self, ev: Event) {
        let vm = self.fx.vm.lock().unwrap().clone().apply(&ev);
        self.fx.refresh(&self.window, &vm);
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
fn format_buttons_are_hidden_with_one_format() {
    let h = Harness::new();
    h.load_shelf();
    assert!(h.find("Format: MP3").is_empty());
}

#[test]
fn format_buttons_start_on_the_most_common() {
    let h = Harness::new();
    h.fx.apply_library("/m".into(), two_formats(), 0);
    let checked = |label: &str| h.find(label).iter().find_map(|e| e.accessible_checked());
    assert_eq!(checked("Format: MP3"), Some(false));
    assert_eq!(checked("Format: Vorbis"), Some(true));
    h.click("X");
    assert_eq!(h.rows(), ["A — v1", "A — v2", "A — v3"]);
}

#[test]
fn a_format_button_switches_the_album() {
    let h = Harness::new();
    h.fx.apply_library("/m".into(), two_formats(), 0);
    h.click("X");
    h.click("Format: MP3");
    assert_eq!(h.window.get_format(), "MP3");
    assert_eq!(h.rows(), ["A — m1", "A — m2"]);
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
    // The list has moved on to v2, and the highlight with it.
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
fn format_switch_while_playing_sends_both_sides() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(started(24));
    h.window.invoke_format_chosen("MP3".into());
    assert_eq!(
        h.sent(),
        [Command::SetList {
            before: ids(&[21]),
            after: ids(&[]),
        }]
    );
    h.window.invoke_format_chosen("Vorbis".into());
    assert_eq!(
        h.sent(),
        [Command::SetList {
            before: ids(&[23]),
            after: ids(&[25]),
        }]
    );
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

// ----- albumArtwork -----

/// A cover of one colour, `w` pixels wide and 2 high.
fn cover(w: u32, red: u8) -> Cover {
    Cover::new(w, 2, [red, 0, 0, 255].repeat(w as usize * 2))
}

/// The shelf, with a cover on Fresh (3 wide) and on Gears' tracks (5
/// wide). Sheik has none.
fn shelf_with_covers() -> Vec<Track> {
    let (fresh, gears) = (cover(3, 10), cover(5, 20));
    shelf()
        .into_iter()
        .map(|t| Track {
            cover: match t.id.0 {
                1 => Some(fresh.clone()),
                2 | 3 => Some(gears.clone()),
                _ => None,
            },
            ..t
        })
        .collect()
}

fn started(id: u64) -> Event {
    Event::PlaybackStarted {
        track_id: TrackId(id),
    }
}

impl Harness {
    fn load_covers(&self) {
        self.fx.apply_library("/m".into(), shelf_with_covers(), 0);
        self.sent();
    }
    fn shown_width(&self) -> u32 {
        self.window.get_shown_cover().size().width
    }
    fn playing_width(&self) -> u32 {
        self.window.get_playing_cover().size().width
    }
    /// Open Cream/Gears and play its first track.
    fn play_gears(&self) {
        self.load_covers();
        self.click("Cream");
        self.click("Gears");
        self.click("Cream — g1");
        self.click("Play");
        self.event(started(2));
    }
}

#[test]
fn opening_an_album_shows_its_cover() {
    let h = Harness::new();
    assert_eq!(h.shown_width(), 0, "an unset image has width 0");
    h.load_covers();
    assert!(h.find("Album cover").is_empty());
    h.click("Cream");
    h.click("Gears");
    assert_eq!(h.find("Album cover").len(), 1);
    let px = h.window.get_shown_cover().to_rgba8().unwrap();
    assert_eq!((px.width(), px.height()), (5, 2));
    let p = px.as_slice()[0];
    assert_eq!((p.r, p.g, p.b, p.a), (20, 0, 0, 255));
}

#[test]
fn an_album_without_a_cover_shows_none() {
    let h = Harness::new();
    h.load_covers();
    h.click("Cream");
    h.click("Gears");
    assert_eq!(h.shown_width(), 5);
    h.click("Back");
    h.click("Zappa/Sheik");
    assert_eq!(h.rows(), ["Zappa — s1"]);
    assert_eq!(h.shown_width(), 0);
    assert!(h.find("Album cover").is_empty());
}

#[test]
fn now_playing_keeps_its_cover_while_browsing() {
    let h = Harness::new();
    h.play_gears();
    assert_eq!(h.playing_width(), 5);
    h.click("Fresh");
    assert_eq!((h.shown_width(), h.playing_width()), (3, 5));
}

#[test]
fn stopping_clears_the_now_playing_cover() {
    let h = Harness::new();
    h.play_gears();
    assert_eq!(h.playing_width(), 5);
    h.event(Event::PlaybackStopped);
    assert_eq!(h.playing_width(), 0);
}

#[test]
fn starting_another_album_changes_the_now_playing_cover() {
    // Neither playing track has a cover of its own, so both covers come
    // from the lists. The second list starts outside the timer.
    let bare = |id, dir, title| at(id, dir, "X", title, 1);
    let covered = |id, dir, title, c| Track {
        cover: Some(c),
        ..at(id, dir, "X", title, 2)
    };
    let tracks = vec![
        bare(1, "A", "a1"),
        covered(2, "A", "a2", cover(3, 1)),
        bare(3, "B", "b1"),
        covered(4, "B", "b2", cover(5, 2)),
    ];
    let h = Harness::new();
    h.fx.apply_library("/m".into(), tracks, 0);
    h.click("A");
    h.click("X — a1");
    h.click("Play");
    h.event(started(1));
    assert_eq!(h.playing_width(), 3);
    h.click("B");
    h.click("X — b1");
    h.event(Event::PlaybackPaused);
    h.click("Play");
    h.event(started(3));
    assert_eq!(h.playing_width(), 5);
}

#[test]
fn unchanged_covers_are_not_converted_again() {
    let h = Harness::new();
    h.play_gears();
    assert_eq!((h.shown_width(), h.playing_width()), (5, 5));
    // Blank both behind the code's back: a repeat conversion would undo it.
    h.window.set_shown_cover(Default::default());
    h.window.set_playing_cover(Default::default());
    h.event(Event::PositionUpdate { ms: 200 });
    h.event(started(3));
    assert_eq!((h.shown_width(), h.playing_width()), (0, 0));
}

#[test]
fn a_cover_does_not_squeeze_the_track_list() {
    let h = Harness::new();
    h.load_covers();
    h.click("Zappa/Sheik");
    let bare = h.find("Zappa — s1")[0].size().width;
    h.click("Cream");
    h.click("Gears");
    let with_cover = h.find("Cream — g1")[0].size().width;
    assert_eq!(bare, with_cover);
}

// ----- artworkDownload -----

impl Harness {
    /// The shelf with its covers, where each track's release has the
    /// track's number. Sheik (release 4) is the one album without a cover.
    fn load_releases(&self) {
        let tracks = shelf_with_covers()
            .into_iter()
            .map(|t| Track {
                release: Some(ReleaseId(t.id.0.into())),
                ..t
            })
            .collect();
        self.fx.apply_library("/m".into(), tracks, 0);
        self.sent();
    }

    /// The releases asked for since the last call.
    fn asked(&self) -> Vec<u128> {
        self.requests.try_iter().map(|r| r.0).collect()
    }

    /// The switch itself. The text inside it has the same label, but
    /// can't be checked.
    fn switch(&self) -> Option<ElementHandle> {
        self.find("Download missing artwork")
            .into_iter()
            .find(|e| e.accessible_checked().is_some())
    }

    fn switch_is_on(&self) -> Option<bool> {
        self.switch()?.accessible_checked()
    }

    /// Click the switch, and report whether downloads are on.
    fn toggle(&self) -> bool {
        self.switch()
            .iter()
            .for_each(|s| s.invoke_accessible_default_action());
        self.fx.artwork.online.load(Ordering::Relaxed)
    }
}

#[test]
fn opening_an_album_without_a_cover_asks_for_it() {
    let h = Harness::new();
    h.load_releases();
    assert_eq!(h.asked(), Vec::<u128>::new(), "nothing is open yet");
    h.click("Zappa/Sheik");
    assert_eq!(h.asked(), [4]);
}

#[test]
fn an_album_with_a_cover_asks_for_nothing() {
    let h = Harness::new();
    h.load_releases();
    h.click("Cream");
    h.click("Gears");
    assert_eq!(h.shown_width(), 5);
    assert_eq!(h.asked(), Vec::<u128>::new());
}

#[test]
fn an_arriving_cover_shows() {
    let h = Harness::new();
    h.load_releases();
    h.click("Zappa/Sheik");
    h.click("Zappa — s1");
    h.click("Play");
    h.event(started(4));
    assert_eq!((h.shown_width(), h.playing_width()), (0, 0));
    h.fx.cover_arrived(ReleaseId(4), cover(7, 1));
    assert_eq!((h.shown_width(), h.playing_width()), (7, 7));
}

#[test]
fn the_switch_starts_off_and_turns_downloads_on() {
    let h = Harness::new();
    h.load_releases();
    assert_eq!(h.switch_is_on(), Some(false));
    h.click("Zappa/Sheik");
    h.asked();
    assert!(h.toggle());
    assert_eq!(h.switch_is_on(), Some(true));
    assert_eq!(h.asked(), [4], "the open album is asked for at once");
}

#[test]
fn turning_the_switch_off_asks_for_nothing() {
    let h = Harness::new();
    h.load_releases();
    h.click("Zappa/Sheik");
    assert!(h.toggle(), "the first click turns it on");
    h.asked();
    assert!(!h.toggle());
    assert_eq!(h.asked(), Vec::<u128>::new());
}

#[test]
fn a_dead_worker_does_no_harm() {
    let mut h = Harness::new();
    h.load_releases();
    // Replacing the receiver drops the one `Artwork` sends to.
    h.requests = mpsc::channel().1;
    h.click("Zappa/Sheik");
    assert_eq!(h.rows(), ["Zappa — s1"]);
}

// ----- skipBack -----

impl Harness {
    /// Whether the button labelled `label` is enabled. `None` when there
    /// is no such button.
    fn enabled(&self, label: &str) -> Option<bool> {
        self.find(label).iter().find_map(|e| e.accessible_enabled())
    }
}

#[test]
fn previous_and_skip_send_their_commands() {
    let h = Harness::new();
    h.play_vorbis();
    h.click("Previous");
    h.click("Skip");
    assert_eq!(h.sent(), [Command::Previous, Command::Next]);
}

#[test]
fn previous_and_skip_are_disabled_when_stopped() {
    let h = Harness::new();
    h.load_shelf();
    assert_eq!(h.enabled("Previous"), Some(false));
    assert_eq!(h.enabled("Skip"), Some(false));
}

#[test]
fn the_button_reads_pause_while_playing() {
    let h = Harness::new();
    h.play_vorbis();
    assert!(h.find("Play").is_empty());
    h.click("Pause");
    assert_eq!(h.sent(), [Command::Pause]);
}

#[test]
fn the_button_stays_pause_when_another_row_is_selected() {
    let h = Harness::new();
    h.play_vorbis();
    h.click("A — v3");
    assert!(h.find("Play").is_empty());
    h.click("Pause");
    assert_eq!(h.sent(), [Command::Pause]);
}

#[test]
fn pause_works_after_the_highlight_is_cleared() {
    // Ctrl+Space clears the list's highlight without a callback.
    let h = Harness::new();
    h.play_vorbis();
    h.click("A — v3");
    h.window.set_selected_row(-1);
    assert_eq!(h.enabled("Pause"), Some(true));
    h.click("Pause");
    assert_eq!(h.sent(), [Command::Pause]);
}

#[test]
fn the_button_stays_pause_after_the_list_moves_on() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(Event::TrackEnded {
        track_id: TrackId(23),
    });
    h.event(started(24));
    assert!(h.find("Play").is_empty());
    assert!(!h.find("Pause").is_empty());
}

#[test]
fn the_button_stays_pause_between_tracks() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(Event::TrackEnded {
        track_id: TrackId(23),
    });
    assert!(h.find("Play").is_empty());
    assert_eq!(h.enabled("Skip"), Some(true));
    assert_eq!(h.enabled("Previous"), Some(true));
}

#[test]
fn the_highlight_moves_with_the_playing_track() {
    let h = Harness::new();
    h.play_vorbis();
    assert_eq!(h.window.get_selected_row(), 0);
    h.click("Skip");
    h.event(started(24));
    assert_eq!(h.window.get_selected_row(), 1, "after Skip");
    h.click("Previous");
    h.event(started(23));
    assert_eq!(h.window.get_selected_row(), 0, "after Previous");
}

#[test]
fn a_position_update_leaves_the_highlight_alone() {
    // Ctrl+Space clears the list's highlight without a callback.
    let h = Harness::new();
    h.play_vorbis();
    h.window.set_selected_row(-1);
    h.event(Event::PositionUpdate { ms: 200 });
    assert_eq!(h.window.get_selected_row(), -1);
}

#[test]
fn the_first_track_can_be_started_again_while_paused() {
    let h = Harness::new();
    h.play_vorbis();
    h.event(started(24));
    h.event(Event::PlaybackPaused);
    h.click("A — v1");
    h.click("Play");
    assert_eq!(h.plays(), vec![23]);
}

// ----- savedLibrary -----

#[test]
fn rescan_is_disabled_until_a_library_is_open() {
    let h = Harness::new();
    assert_eq!(h.enabled("Rescan"), Some(false));
    h.load_shelf();
    assert_eq!(h.enabled("Rescan"), Some(true));
}

#[test]
fn an_update_keeps_the_highlight_on_the_playing_track() {
    let h = Harness::new();
    h.play_vorbis();
    let rows = h.rows();
    let new = at(31, "Q", "Q", "q1", 1);
    let tracks = [new].into_iter().chain(two_formats()).collect();
    let change = Change {
        added: 1,
        ..Change::default()
    };
    h.fx.update_library("/m".into(), tracks, 0, change);
    assert_eq!(h.entries(), ["Q", "X"]);
    assert_eq!(h.window.get_entry_row(), 1, "X is still open");
    assert_eq!(h.rows(), rows);
    assert_eq!(h.window.get_selected_row(), 0);
    assert_eq!(h.window.get_status(), "6 tracks (1 new)");
    assert!(h.fx.vm.lock().unwrap().is_playing);
}

// ----- playerUI A -----

use bangrs_ui::settings::{Settings, Theme};
use slint::SharedString;
use slint::platform::{Key, PointerEventButton, WindowEvent};

impl Harness {
    /// Click with the mouse, which also gives a list the focus.
    fn press(&self, label: &str) {
        let found = self.find(label);
        assert!(!found.is_empty(), "no element labelled {label:?}");
        found[0].mock_single_click(PointerEventButton::Left);
    }

    fn key(&self, key: impl Into<SharedString>) {
        let text = key.into();
        let window = self.window.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// Let `changed` callbacks run, as the event loop would.
    fn settle(&self) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    }

    /// Choose from the theme menu, which reads `now` at the moment.
    fn choose_theme(&self, now: &str, next: &str) {
        self.click(&format!("Theme: {now}"));
        self.click(next);
        self.settle();
    }

    /// Three tracks, a0 to a2, listed at once.
    fn load_album(&self) {
        self.fx.apply_library("/a".into(), album(0, "a"), 0);
        self.sent();
    }
}

#[test]
fn the_theme_follows_the_system_at_first() {
    // The test backend reports no preference, which counts as light.
    let h = Harness::new();
    assert_eq!(h.window.get_theme_mode(), 0);
    assert!(!h.window.get_is_dark());
    assert_eq!(h.find("Theme: System").len(), 1);
}

#[test]
fn choosing_a_theme_changes_and_saves_it() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::saving_in(Some(dir.path()));
    h.choose_theme("System", "Dark");
    assert!(h.window.get_is_dark());
    assert_eq!(h.fx.settings.theme(), Theme::Dark);

    let next = Harness::saving_in(Some(dir.path()));
    assert!(next.window.get_is_dark(), "restored at the next launch");
}

#[test]
fn choosing_system_forgets_the_saved_theme() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("theme"), "dark").unwrap();
    let h = Harness::saving_in(Some(dir.path()));
    assert!(h.window.get_is_dark());
    h.choose_theme("Dark", "System");
    assert!(!h.window.get_is_dark());
    assert_eq!(h.fx.settings.theme(), Theme::System);
}

#[test]
fn the_theme_menu_works_from_the_keyboard() {
    let h = Harness::new();
    h.click("Theme: System");
    [Key::DownArrow, Key::DownArrow]
        .into_iter()
        .for_each(|k| h.key(k));
    h.key(Key::Return);
    h.settle();
    assert_eq!(h.window.get_theme_mode(), 2);
    assert!(h.find("Light").is_empty(), "the menu has closed");

    h.click("Theme: Dark");
    assert!(!h.find("Light").is_empty());
    h.key(Key::Escape);
    assert!(h.find("Light").is_empty());
    assert_eq!(h.window.get_theme_mode(), 2, "Escape changes nothing");
}

#[test]
fn hiding_the_sidebar_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::saving_in(Some(dir.path()));
    h.click("Hide sidebar");
    assert!(h.window.get_sidebar_hidden());
    assert!(h.fx.settings.hide_sidebar.is_on());

    let next = Harness::saving_in(Some(dir.path()));
    next.click("Show sidebar");
    assert!(!next.window.get_sidebar_hidden());
    assert!(!next.fx.settings.hide_sidebar.is_on());
}

#[test]
fn the_open_album_survives_hiding_the_sidebar() {
    let h = Harness::new();
    h.load_shelf();
    h.click("Cream");
    h.click("Gears");
    h.click("Hide sidebar");
    assert!(h.window.get_sidebar_hidden());
    assert_eq!(h.rows(), ["Cream — g1", "Cream — g2"]);
    h.click("Show sidebar");
    assert_eq!(h.entries(), ["Fresh", "Gears"]);
    assert_eq!(h.window.get_entry_row(), 1);
}

#[test]
fn the_status_shows_while_the_sidebar_is_hidden() {
    let h = Harness::new();
    h.load_album();
    h.click("Hide sidebar");
    assert!(h.window.get_sidebar_hidden());
    assert!(h.find("3 tracks")[0].size().width > 0.0);
}

#[test]
fn enter_plays_the_highlighted_row() {
    let h = Harness::new();
    h.load_album();
    h.press("a1");
    h.key(Key::Return);
    assert_eq!(h.plays(), vec![1]);
}

#[test]
fn space_pauses_and_resumes() {
    let h = Harness::new();
    h.load_album();
    h.press("a1");
    h.key(" ");
    assert_eq!(h.plays(), vec![1]);
    h.event(started(1));
    h.key(" ");
    assert_eq!(h.sent(), [Command::Pause]);
    h.event(Event::PlaybackPaused);
    h.key(" ");
    assert_eq!(h.sent(), [Command::Resume]);
}

#[test]
fn home_and_end_reach_both_ends_of_the_list() {
    let h = Harness::new();
    h.load_album();
    h.press("a1");
    h.key(Key::End);
    assert_eq!((h.window.get_selected_row(), h.vm_selected_row()), (2, 2));
    h.key(Key::Home);
    assert_eq!((h.window.get_selected_row(), h.vm_selected_row()), (0, 0));
}

#[test]
fn arrows_pass_a_folder_and_enter_opens_it() {
    // Cream is a folder, and Zappa/Sheik an album.
    let h = Harness::new();
    h.load_shelf();
    h.press("Zappa/Sheik");
    h.key(Key::UpArrow);
    assert_eq!(h.entries(), ["Cream", "Zappa/Sheik"], "only outlined");
    assert_eq!(h.rows(), ["Zappa — s1"]);
    h.key(Key::Return);
    assert_eq!(h.entries(), ["Fresh", "Gears"]);
    h.key(Key::DownArrow);
    h.key(Key::DownArrow);
    h.key(Key::Return);
    assert_eq!(h.rows(), ["Cream — g1", "Cream — g2"]);
}

// ----- playerUI B -----

use std::collections::HashMap;

impl Harness {
    /// The tracks whose years were asked for, one list per request.
    fn years_asked(&self) -> Vec<Vec<u64>> {
        self.years
            .try_iter()
            .map(|files| files.into_iter().map(|(id, _)| id.0).collect())
            .collect()
    }

    fn open_gears(&self) {
        self.click("Cream");
        self.click("Gears");
    }
}

/// What the thread reports for Gears' two tracks.
fn gears_years(year: Option<u16>) -> HashMap<TrackId, Option<u16>> {
    [2, 3].map(|id| (TrackId(id), year)).into()
}

#[test]
fn opening_an_album_asks_for_its_missing_years() {
    let h = Harness::new();
    let tracks = shelf()
        .into_iter()
        .map(|t| Track {
            year: (t.id.0 == 2).then_some(1972),
            ..t
        })
        .collect();
    h.fx.apply_library("/m".into(), tracks, 0);
    h.open_gears();
    assert_eq!(h.years_asked(), [[3]], "track 2 has a year");
}

#[test]
fn an_album_is_read_for_years_only_once() {
    let h = Harness::new();
    h.load_shelf();
    h.open_gears();
    assert_eq!(h.years_asked(), [[2, 3]]);
    h.fx.years_arrived(gears_years(None));
    h.click("Fresh");
    h.click("Gears");
    assert_eq!(h.years_asked(), [[1]], "only Fresh is new");
}

#[test]
fn a_year_that_arrives_late_shows_in_the_heading() {
    let h = Harness::new();
    h.load_shelf();
    h.open_gears();
    assert_eq!(h.window.get_album_title(), "Gears");
    assert_eq!(h.window.get_album_artist(), "Cream");
    assert_eq!(h.window.get_album_details(), "2 tracks · 1 min");
    h.fx.years_arrived(gears_years(Some(1972)));
    assert_eq!(h.window.get_album_details(), "1972 · 2 tracks · 1 min");
}

#[test]
fn the_bar_shows_the_title_and_length() {
    let h = Harness::new();
    assert!(h.find("Seek").is_empty(), "no bar while stopped");
    h.play_vorbis();
    assert_eq!(h.window.get_now_title(), "v1");
    assert_eq!(h.window.get_now_subtitle(), "A — X");
    assert_eq!(h.window.get_duration_ms(), 1000);
    assert_eq!(h.window.get_playing_row(), 0);
    assert_eq!(h.find("Seek").len(), 1);
    h.event(Event::PlaybackStopped);
    assert_eq!(h.window.get_now_title(), "");
    assert!(h.find("Seek").is_empty());
}

#[test]
fn the_album_title_has_room_in_the_smallest_window() {
    // Beside a cover, with the sidebar open and several formats.
    let h = Harness::new();
    let tracks = two_formats()
        .into_iter()
        .map(|t| Track {
            album: Some("Sheik".into()),
            cover: Some(cover(3, 10)),
            ..t
        })
        .collect();
    h.fx.apply_library("/m".into(), tracks, 0);
    h.click("X");
    let window = h.window.window();
    window.set_size(slint::LogicalSize::new(760.0, 480.0));
    let width = h.find("Sheik")[0].size().width;
    assert!(width >= 200.0, "only {width} px wide");
}

#[test]
fn track_numbers_line_up_under_their_heading() {
    let h = Harness::new();
    h.load_shelf();
    h.open_gears();
    let right = |label: &str| {
        let e = &h.find(label)[0];
        e.absolute_position().x + e.size().width
    };
    assert_eq!(right("1"), right("#"));
}

// ----- playerUI C -----

impl Harness {
    /// Drag the slider `label` from one place to another, 0 to 1.
    fn drag(&self, label: &str, from: f32, to: f32) {
        let slider = &self.find(label)[0];
        let (corner, size) = (slider.absolute_position(), slider.size());
        let at = |part: f32| {
            slint::LogicalPosition::new(corner.x + size.width * part, corner.y + size.height / 2.0)
        };
        let button = PointerEventButton::Left;
        [
            WindowEvent::PointerMoved { position: at(from) },
            WindowEvent::PointerPressed {
                position: at(from),
                button,
            },
            WindowEvent::PointerMoved { position: at(to) },
            WindowEvent::PointerReleased {
                position: at(to),
                button,
            },
        ]
        .into_iter()
        .for_each(|e| self.window.window().dispatch_event(e));
    }
}

#[test]
fn releasing_the_bar_sends_a_seek() {
    let h = Harness::new();
    h.play_vorbis(); // v1, 1 s long
    h.drag("Seek", 0.1, 0.5);
    let sent = h.sent();
    let [Command::Seek(to)] = sent[..] else {
        panic!("sent {sent:?}")
    };
    assert!((480..=520).contains(&to.as_millis()), "sought {to:?}");
    assert_eq!(h.window.get_position_ms() as u128, to.as_millis());
}

// ----- playerUI D -----

impl Harness {
    /// Start with the slider at `level`.
    fn at_volume(level: f32) -> Self {
        let h = Harness::new();
        h.window.set_volume(level);
        h.window.set_heard_volume(level);
        h
    }

    fn gain(&self) -> f32 {
        self.fx.volume.gain()
    }
}

#[test]
fn mute_and_unmute_return_to_the_last_level() {
    let h = Harness::at_volume(0.6);
    h.click("Mute");
    assert_eq!((h.window.get_volume(), h.gain()), (0.0, 0.0));
    h.click("Unmute");
    assert_eq!(h.window.get_volume(), 0.6);
    assert!((h.gain() - 0.216).abs() < 1e-4, "0.6 cubed: {}", h.gain());
}

#[test]
fn unmute_after_dragging_to_zero_is_not_full_volume() {
    let h = Harness::at_volume(0.6);
    h.drag("Volume", 0.5, 0.0);
    assert_eq!(h.window.get_volume(), 0.0);
    h.click("Unmute");
    assert_eq!(h.window.get_volume(), 0.6, "the level before the drag");
}

#[test]
fn unmute_after_stepping_to_zero_is_not_full_volume() {
    let h = Harness::at_volume(0.1);
    let step_down = || h.find("Volume")[0].invoke_accessible_decrement_action();
    step_down();
    step_down();
    assert_eq!(h.window.get_volume(), 0.0, "exactly 0, not nearly");
    h.click("Unmute");
    let level = h.window.get_volume();
    assert!((level - 0.05).abs() < 1e-4, "the last step: {level}");
}

// ----- the player bar -----

#[test]
fn the_time_is_not_a_second_behind() {
    // 62 / 185 * 185 comes out just under 62.
    let h = Harness::new();
    h.window.set_duration_ms(185_000);
    h.window.set_position_ms(62_000);
    assert_eq!(h.find("1:02").len(), 1);
}

#[test]
fn the_buttons_are_centered() {
    let h = Harness::new();
    let size = slint::LogicalSize::new(1100.0, 720.0);
    h.window.window().set_size(size);
    let (first, last) = (&h.find("Previous")[0], &h.find("Skip")[0]);
    let left = first.absolute_position().x;
    let right = last.absolute_position().x + last.size().width;
    let off = (left + right) / 2.0 - size.width / 2.0;
    assert!(off.abs() < 1.0, "{off} px off center");
}

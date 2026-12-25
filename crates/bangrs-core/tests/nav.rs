//! The browser's drill-down navigation and selection, without a window.

use bangrs_core::{
    AudioFormat, BrowseMode, Catalog, Change, EntryKind, Event, Library, Nav, Step, Track, TrackId,
    ViewModel, update_summary,
};
use camino::Utf8Path;
use std::sync::Arc;
use std::time::Duration;

const MP3: AudioFormat = AudioFormat::MP3;
const VORBIS: AudioFormat = AudioFormat::VORBIS;

/// Track `id` in `/m/{dir}`, by `artist` on `album`, numbered `n`.
fn t(id: u64, dir: &str, artist: &str, album: &str, n: u32) -> Track {
    Track {
        id: TrackId(id),
        path: Utf8Path::new("/m").join(dir).join(format!("{id}.mp3")),
        cover: None,
        release: None,
        year: None,
        title: format!("t{id}"),
        artist: Some(artist.into()),
        album: Some(album.into()),
        duration: Duration::from_secs(60 + id),
        sample_rate: 44_100,
        channels: 2,
        replay_gain_db: None,
        disc: Some(1),
        track_number: Some(n),
        album_artist: None,
        format: MP3,
    }
}

/// `/m/Cream/Fresh` (1), `/m/Cream/Gears` (2, 3) and `/m/Zappa/Sheik`
/// (4), plus a loose track (5) directly in `/m`.
fn library() -> Vec<Track> {
    vec![
        t(1, "Cream/Fresh", "Cream", "Fresh", 1),
        t(2, "Cream/Gears", "Cream", "Gears", 1),
        t(3, "Cream/Gears", "Cream", "Gears", 2),
        t(4, "Zappa/Sheik", "Zappa", "Sheik", 1),
        t(5, "", "Loose", "Single", 1),
    ]
}

fn catalog() -> Catalog {
    Catalog::new(&library(), Utf8Path::new("/m"))
}

fn ids(v: &[u64]) -> Vec<TrackId> {
    v.iter().copied().map(TrackId).collect()
}

/// Apply `steps` from the start.
fn walk(cat: &Catalog, steps: &[Step]) -> Nav {
    steps
        .iter()
        .cloned()
        .fold(Nav::start(cat), |nav, step| nav.step(cat, step))
}

// ----- Catalog -----

#[test]
fn folders_mirror_the_folder_tree() {
    let cat = catalog();
    let top: Vec<&str> = cat
        .folders
        .children
        .iter()
        .map(|n| n.label.as_str())
        .collect();
    assert_eq!(top, ["Cream", "Zappa/Sheik"]);
    assert_eq!(cat.folders.children[0].children.len(), 2);
}

#[test]
fn artists_hold_their_albums_as_leaves() {
    let cat = catalog();
    let shelf: Vec<(&str, Vec<&str>)> = cat
        .artists
        .children
        .iter()
        .map(|a| {
            let albums = a.children.iter().map(|c| c.label.as_str());
            (a.label.as_str(), albums.collect())
        })
        .collect();
    assert_eq!(
        shelf,
        vec![
            ("Cream", vec!["Fresh", "Gears"]),
            ("Loose", vec!["Single"]),
            ("Zappa", vec!["Sheik"]),
        ]
    );
    assert!(cat.artists.children[0].children[1].children.is_empty());
}

// ----- Moving around -----

#[test]
fn start_is_the_folders_root_in_the_default_format() {
    let cat = catalog();
    let nav = Nav::start(&cat);
    assert_eq!(nav.mode, BrowseMode::Folders);
    assert_eq!(nav.format, Some(MP3));
    assert_eq!(nav.entries(&cat), ["Cream", "Zappa/Sheik"]);
    assert_eq!(nav.shown(&cat), ids(&[5]), "the root's own tracks");
    assert!(!nav.can_go_back());
}

#[test]
fn opening_an_entry_with_children_goes_into_it() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0)]);
    assert_eq!(nav.entries(&cat), ["Fresh", "Gears"]);
    assert_eq!(nav.shown(&cat), ids(&[]));
    assert_eq!(nav.entry_row(), -1);
    assert!(nav.can_go_back());
}

#[test]
fn opening_a_leaf_shows_its_tracks() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0), Step::Open(1)]);
    assert_eq!(nav.entries(&cat), ["Fresh", "Gears"], "the list stays");
    assert_eq!(nav.shown(&cat), ids(&[2, 3]));
    assert_eq!(nav.entry_row(), 1);
}

#[test]
fn opening_a_missing_or_negative_row_does_nothing() {
    let cat = catalog();
    let start = Nav::start(&cat);
    assert_eq!(walk(&cat, &[Step::Open(7)]), start);
    assert_eq!(walk(&cat, &[Step::Open(-1)]), start);
}

#[test]
fn back_goes_up_one_level_and_closes_the_leaf() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0), Step::Open(1), Step::Back]);
    assert_eq!(nav.entries(&cat), ["Cream", "Zappa/Sheik"]);
    assert_eq!((nav.open, nav.entry_row()), (None, -1));
}

#[test]
fn back_at_the_root_only_closes_the_leaf() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(1), Step::Back]);
    assert_eq!(nav, Nav::start(&cat));
}

#[test]
fn switching_view_goes_to_its_root() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0), Step::Mode(BrowseMode::Artists)]);
    assert_eq!(nav.entries(&cat), ["Cream", "Loose", "Zappa"]);
    let nav = nav.step(&cat, Step::Open(2));
    assert_eq!(nav.entries(&cat), ["Sheik"]);
    let nav = nav.step(&cat, Step::Open(0));
    assert_eq!(nav.shown(&cat), ids(&[4]));
}

// ----- Formats -----

/// One album, two tracks in MP3 (1, 2) and three in Vorbis (3, 4, 5),
/// side by side in one folder.
fn two_formats() -> Catalog {
    Catalog::new(&two_format_tracks(), Utf8Path::new("/m"))
}

fn two_format_tracks() -> Vec<Track> {
    (1..=5)
        .map(|id| {
            let n = [1, 2, 1, 2, 3][id as usize - 1];
            let format = match id {
                1 | 2 => MP3,
                _ => VORBIS,
            };
            Track {
                format,
                ..t(id, "A", "A", "X", n)
            }
        })
        .collect()
}

#[test]
fn catalog_lists_formats_and_picks_the_most_common() {
    let cat = two_formats();
    assert_eq!(cat.formats, [MP3, VORBIS]);
    assert_eq!(cat.default_format, Some(VORBIS));
}

#[test]
fn choosing_a_format_switches_the_tracks() {
    let cat = two_formats();
    let nav = walk(&cat, &[Step::Open(0)]);
    assert_eq!(nav.shown(&cat), ids(&[3, 4, 5]));
    let nav = nav.step(&cat, Step::Format("MP3".into()));
    assert_eq!(nav.format, Some(MP3));
    assert_eq!(nav.shown(&cat), ids(&[1, 2]));
}

#[test]
fn an_unknown_format_label_changes_nothing() {
    let cat = two_formats();
    let nav = Nav::start(&cat);
    assert_eq!(nav.clone().step(&cat, Step::Format("AAC".into())), nav);
}

// ----- Selection -----

#[test]
fn selecting_a_row_keeps_its_track_id() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0), Step::Open(1), Step::Select(1)]);
    assert_eq!(nav.selected, Some(TrackId(3)));
}

#[test]
fn selecting_a_negative_row_clears_the_selection() {
    let cat = catalog();
    let nav = walk(&cat, &[Step::Open(0), Step::Open(1), Step::Select(1)]);
    assert_eq!(nav.step(&cat, Step::Select(-1)).selected, None);
}

#[test]
fn selection_survives_moving_around() {
    let cat = catalog();
    let nav = walk(
        &cat,
        &[
            Step::Open(0),
            Step::Open(1),
            Step::Select(1),
            Step::Back,
            Step::Mode(BrowseMode::Artists),
        ],
    );
    assert_eq!(nav.selected, Some(TrackId(3)));
}

// ----- ViewModel -----

fn loaded() -> ViewModel {
    let lib = Arc::new(Library::new(library()));
    ViewModel::default().set_library(lib, Utf8Path::new("/m"))
}

fn row_ids(vm: &ViewModel) -> Vec<TrackId> {
    vm.tracks.iter().map(|r| r.id).collect()
}

#[test]
fn set_library_starts_at_the_root_with_nothing_selected() {
    let vm = loaded()
        .navigate(Step::Open(0))
        .navigate(Step::Open(1))
        .navigate(Step::Select(0));
    let lib = Arc::new(Library::new(library()));
    let vm = vm.set_library(lib, Utf8Path::new("/m"));
    assert_eq!(vm.nav.path, Vec::<usize>::new());
    assert_eq!(vm.nav.selected, None);
    assert_eq!(row_ids(&vm), ids(&[5]));
}

#[test]
fn set_library_keeps_the_view() {
    let vm = loaded().navigate(Step::Mode(BrowseMode::Artists));
    let lib = Arc::new(Library::new(library()));
    let vm = vm.set_library(lib, Utf8Path::new("/m"));
    assert_eq!(vm.nav.mode, BrowseMode::Artists);
}

#[test]
fn navigate_refreshes_the_track_rows() {
    let vm = loaded().navigate(Step::Open(0)).navigate(Step::Open(1));
    assert_eq!(row_ids(&vm), ids(&[2, 3]));
    assert_eq!(vm.tracks[1].title, "t3");
}

#[test]
fn selected_row_follows_the_track_id() {
    let vm = loaded()
        .navigate(Step::Open(0))
        .navigate(Step::Open(1))
        .navigate(Step::Select(1));
    assert_eq!(vm.selected_row(), 1);
    let vm = vm.navigate(Step::Open(0));
    assert_eq!(vm.selected_row(), -1, "not in Fresh");
    let vm = vm.navigate(Step::Open(1));
    assert_eq!(vm.selected_row(), 1, "back in Gears");
}

// ----- Playing -----

/// The two-format album open, its first Vorbis track (3) selected,
/// started and playing.
fn playing() -> ViewModel {
    let lib = Arc::new(Library::new(two_format_tracks()));
    ViewModel::default()
        .set_library(lib, Utf8Path::new("/m"))
        .navigate(Step::Open(0))
        .navigate(Step::Select(0))
        .start_list(&ids(&[3, 4, 5]), 0)
        .apply(&Event::PlaybackStarted {
            track_id: TrackId(3),
        })
}

#[test]
fn play_resumes_only_when_paused_on_the_started_row() {
    assert!(!playing().play_resumes());
    let paused = playing().apply(&Event::PlaybackPaused);
    assert!(paused.play_resumes());
    assert!(!paused.navigate(Step::Select(1)).play_resumes());
}

#[test]
fn around_continues_the_album_in_the_new_format() {
    let vm = playing().navigate(Step::Format("MP3".into()));
    assert_eq!(vm.around(), Some((ids(&[]), ids(&[2]))));
}

#[test]
fn around_comes_from_the_playing_album_not_the_open_one() {
    let vm = playing()
        .navigate(Step::Mode(BrowseMode::Artists))
        .navigate(Step::Format("MP3".into()));
    assert_eq!(row_ids(&vm), ids(&[]));
    assert_eq!(vm.around(), Some((ids(&[]), ids(&[2]))));
}

#[test]
fn around_is_none_when_stopped_or_after_a_swap() {
    assert_eq!(playing().apply(&Event::PlaybackStopped).around(), None);
    let other = Arc::new(Library::new(vec![t(9, "B", "B", "Y", 1)]));
    let vm = playing().set_library(other, Utf8Path::new("/m"));
    assert_eq!(vm.around(), None);
}

#[test]
fn around_lists_both_sides() {
    let second = playing().apply(&started(4));
    let mp3 = second.navigate(Step::Format("MP3".into()));
    assert_eq!(mp3.around(), Some((ids(&[1]), ids(&[]))));
    let vorbis = mp3.navigate(Step::Format("Vorbis".into()));
    assert_eq!(vorbis.around(), Some((ids(&[3]), ids(&[5]))));
}

fn started(id: u64) -> Event {
    Event::PlaybackStarted {
        track_id: TrackId(id),
    }
}

#[test]
fn shows_pause_while_playing_whatever_is_selected() {
    assert!(playing().shows_pause());
    let other = playing().navigate(Step::Select(1));
    assert!(other.shows_pause(), "another track");
    assert!(playing().navigate(Step::Select(-1)).shows_pause());
    let unlisted = other.navigate(Step::Mode(BrowseMode::Artists));
    assert!(unlisted.shows_pause(), "the selected track isn't listed");
}

#[test]
fn shows_pause_is_false_unless_playing() {
    assert!(!playing().apply(&Event::PlaybackPaused).shows_pause());
    assert!(!playing().apply(&Event::PlaybackStopped).shows_pause());
    assert!(!loaded().shows_pause());
}

#[test]
fn play_resumes_on_the_playing_track() {
    let paused = playing()
        .apply(&started(4))
        .apply(&Event::PlaybackPaused)
        .navigate(Step::Select(1));
    assert!(paused.play_resumes());
    assert!(!paused.clone().navigate(Step::Select(2)).play_resumes());
    let first = paused.navigate(Step::Select(0));
    assert!(!first.play_resumes(), "where the list started");
}

#[test]
fn the_button_and_skip_hold_between_tracks() {
    let vm = playing().apply(&Event::TrackEnded {
        track_id: TrackId(3),
    });
    assert!(vm.shows_pause());
    assert!(vm.can_skip());
}

#[test]
fn skip_is_enabled_while_playing_or_paused() {
    assert!(playing().can_skip());
    assert!(playing().apply(&Event::PlaybackPaused).can_skip());
    assert!(!playing().apply(&Event::PlaybackStopped).can_skip());
    assert!(!loaded().can_skip());
}

#[test]
fn the_selection_follows_the_playing_track() {
    let vm = playing().apply(&started(4));
    assert_eq!(vm.selected_row(), 1, "the next track");
    let vm = vm.navigate(Step::Select(2)).apply(&started(3));
    assert_eq!(vm.selected_row(), 0, "even from another row");
}

#[test]
fn the_selection_ignores_a_track_from_a_replaced_library() {
    let other = Arc::new(Library::new(vec![t(9, "", "B", "Y", 1)]));
    let vm = playing()
        .set_library(other, Utf8Path::new("/m"))
        .navigate(Step::Select(0))
        .apply(&started(4));
    assert_eq!(vm.nav.selected, Some(TrackId(9)));
}

// ----- Updating a library -----

#[test]
fn every_format_label_is_found_again() {
    [
        AudioFormat::MP3,
        AudioFormat::VORBIS,
        AudioFormat::OPUS,
        AudioFormat::FLAC,
        AudioFormat::WAV,
        AudioFormat::OTHER,
    ]
    .into_iter()
    .for_each(|f| assert_eq!(AudioFormat::from_label(f.label()), Some(f)));
    assert_eq!(AudioFormat::from_label("mp3"), None);
}

fn updated(vm: ViewModel, tracks: Vec<Track>) -> ViewModel {
    let lib = Arc::new(Library::new(tracks));
    vm.update_library(lib, Utf8Path::new("/m"))
}

/// `library()` and one more track.
fn library_and(track: Track) -> Vec<Track> {
    library().into_iter().chain([track]).collect()
}

/// The level and the open leaf.
fn place(vm: &ViewModel) -> (&[usize], Option<usize>) {
    (&vm.nav.path, vm.nav.open)
}

#[test]
fn an_update_keeps_the_open_album() {
    let gears = loaded().navigate(Step::Open(0)).navigate(Step::Open(1));
    assert_eq!(row_ids(&gears), ids(&[2, 3]));
    let new = t(6, "Abba/Gold", "Abba", "Gold", 1);
    let vm = updated(gears, library_and(new));
    assert_eq!(place(&vm), (&[1][..], Some(1)), "Cream is second now");
    assert_eq!(row_ids(&vm), ids(&[2, 3]));
}

#[test]
fn an_update_finds_an_album_whose_folder_was_split() {
    // One album, so the folder shows as "Zappa/Sheik".
    let sheik = loaded().navigate(Step::Open(1));
    assert_eq!(row_ids(&sheik), ids(&[4]));
    let new = t(6, "Zappa/Apostrophe", "Zappa", "Apostrophe", 1);
    let vm = updated(sheik, library_and(new));
    assert_eq!(place(&vm), (&[1][..], Some(1)));
    assert_eq!(row_ids(&vm), ids(&[4]));
}

#[test]
fn an_update_goes_where_most_of_the_album_is() {
    let album = |first: &str| {
        vec![
            t(1, "G", "A", first, 1),
            t(2, "G", "A", "G", 2),
            t(3, "G", "A", "G", 3),
        ]
    };
    let lib = Arc::new(Library::new(album("G")));
    let vm = ViewModel::default()
        .set_library(lib, Utf8Path::new("/m"))
        .navigate(Step::Mode(BrowseMode::Artists))
        .navigate(Step::Open(0))
        .navigate(Step::Open(0));
    assert_eq!(row_ids(&vm), ids(&[1, 2, 3]));
    // Track 1's album tag changes. The rest stays put.
    let vm = updated(vm, album("Other"));
    assert_eq!(row_ids(&vm), ids(&[2, 3]));
}

#[test]
fn an_update_stops_at_the_last_level_left() {
    let deep = vec![
        t(1, "A/B/X", "A", "X", 1),
        t(2, "A/B/Y", "A", "Y", 1),
        t(3, "A/C", "A", "C", 1),
        t(4, "Z", "Z", "Z", 1),
    ];
    let vm = ViewModel::default()
        .set_library(Arc::new(Library::new(deep)), Utf8Path::new("/m"))
        .navigate(Step::Open(0))
        .navigate(Step::Open(0));
    assert_eq!(vm.nav.entries(&vm.catalog), ["X", "Y"]);
    let without_b = vec![
        t(3, "A/C", "A", "C", 1),
        t(5, "A/D", "A", "D", 1),
        t(4, "Z", "Z", "Z", 1),
    ];
    let vm = updated(vm, without_b);
    assert_eq!(place(&vm), (&[0][..], None));
    assert_eq!(vm.nav.entries(&vm.catalog), ["C", "D"]);
}

#[test]
fn an_update_keeps_the_selection_if_it_exists() {
    let vm = loaded()
        .navigate(Step::Open(0))
        .navigate(Step::Open(1))
        .navigate(Step::Select(1));
    let vm = updated(vm, library());
    assert_eq!(vm.nav.selected, Some(TrackId(3)));
    let without_3 = library().into_iter().filter(|t| t.id != TrackId(3));
    let vm = updated(vm, without_3.collect());
    assert_eq!(vm.nav.selected, None);
}

#[test]
fn an_update_leaves_playback_and_the_banner_alone() {
    let before = ViewModel {
        error_banner: Some("no sound".into()),
        ..playing()
    };
    let vm = updated(before.clone(), two_format_tracks()[..4].to_vec());
    assert_eq!(vm.library.len(), 4);
    assert!(vm.is_playing);
    assert_eq!(vm.current_track, before.current_track);
    assert_eq!(vm.list, before.list);
    assert_eq!(vm.error_banner, before.error_banner);
}

#[test]
fn the_summary_lists_what_changed() {
    let change = Change {
        added: 6,
        updated: 0,
        removed: 1,
    };
    assert_eq!(
        update_summary(2003, 0, change),
        "2003 tracks (6 new, 1 removed)"
    );
    let updated = Change {
        updated: 2,
        ..Change::default()
    };
    assert_eq!(
        update_summary(10, 1, updated),
        "10 tracks, 1 files skipped (2 changed)"
    );
    assert_eq!(update_summary(10, 0, Change::default()), "10 tracks");
}

#[test]
fn entries_are_folders_artists_or_albums() {
    let cat = catalog();
    let kind = |steps: &[Step]| walk(&cat, steps).entry_kind();
    let artists = Step::Mode(BrowseMode::Artists);
    assert_eq!(kind(&[]), EntryKind::Folder);
    assert_eq!(kind(&[Step::Open(0)]), EntryKind::Folder);
    assert_eq!(kind(std::slice::from_ref(&artists)), EntryKind::Artist);
    assert_eq!(kind(&[artists, Step::Open(0)]), EntryKind::Album);
}

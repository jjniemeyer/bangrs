//! Libraries kept between runs.

use bangrs_core::{AudioFormat, Cover, ReleaseId, Track, TrackId};
use bangrs_scan::cover::{Covers, fnv1a};
use bangrs_scan::{Entry, FakeScanner, Stamp, Store};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KEY: u64 = 7;
const IDS: FakeScanner = FakeScanner { items: vec![] };

fn store(dir: &Path) -> Store {
    Store {
        cache: Some(dir.join("cache")),
        last: Some(dir.join("config").join("last-library")),
    }
}

/// A 2 by 1 picture, one pixel half transparent.
fn covers() -> Covers {
    let cover = Cover::new(2, 1, vec![9, 8, 7, 255, 1, 2, 3, 128]);
    Covers::from([(KEY, Some(cover))])
}

fn stamp(n: u64) -> Stamp {
    Stamp {
        size: n,
        modified: 1_700_000_000_123_456_789 + n,
    }
}

/// Track `id` with every field set.
fn full(id: u64, cover: Option<Cover>) -> Entry {
    let path = camino::Utf8PathBuf::from(format!("/m/{id}.ogg"));
    let track = Track {
        id: TrackId(id),
        path: path.clone(),
        title: "Ænima".into(),
        artist: Some("Tool".into()),
        album: Some("Album".into()),
        duration: Duration::from_millis(61_234),
        sample_rate: 48_000,
        channels: 2,
        replay_gain_db: None,
        disc: Some(2),
        track_number: Some(3),
        album_artist: Some("Various".into()),
        format: AudioFormat::OPUS,
        cover,
        release: Some(ReleaseId(0x00a1_b2c3)),
        year: None,
    };
    Entry {
        path,
        stamp: stamp(id),
        track: Some(track),
    }
}

/// Tracks 1 and 2 share a cover, 3 has none, and 4 couldn't be read.
fn entries(covers: &Covers) -> Vec<Entry> {
    let cover = covers[&KEY].clone();
    let failed = Entry {
        path: "/m/4.ogg".into(),
        stamp: stamp(4),
        track: None,
    };
    vec![
        full(1, cover.clone()),
        full(2, cover),
        full(3, None),
        failed,
    ]
}

/// Save the four entries as `/m`.
fn saved(store: &Store) {
    let covers = covers();
    let entries = entries(&covers);
    store.save(Path::new("/m"), &entries, &covers).unwrap();
}

fn load(store: &Store, root: &str) -> Option<Vec<Entry>> {
    store.load(Path::new(root), &IDS, &mut Covers::new())
}

/// The library file `saved` wrote.
fn library_file(dir: &Path) -> PathBuf {
    let mut files = fs::read_dir(dir.join("cache/libraries")).unwrap();
    files.next().unwrap().unwrap().path()
}

/// Without what differs after a load: the ID, and the cover, which is
/// only ever equal to itself.
fn plain(e: &Entry) -> Entry {
    let track = e.track.clone().map(|t| Track {
        id: TrackId(0),
        cover: None,
        ..t
    });
    Entry { track, ..e.clone() }
}

fn cover(e: &Entry) -> Option<&Cover> {
    e.track.as_ref()?.cover.as_ref()
}

#[test]
fn a_library_comes_back_the_same() {
    let dir = tempfile::tempdir().unwrap();
    saved(&store(dir.path()));
    let loaded = load(&store(dir.path()), "/m").expect("a saved library");

    let covers = covers();
    let want: Vec<_> = entries(&covers).iter().map(plain).collect();
    let got: Vec<_> = loaded.iter().map(plain).collect();
    assert_eq!(got, want);

    let pixels = |c: &Cover| (c.size(), c.rgba().to_vec());
    let want = covers[&KEY].as_ref().map(pixels);
    assert_eq!(cover(&loaded[0]).map(pixels), want);
    assert_eq!(cover(&loaded[2]), None);
}

#[test]
fn tracks_share_a_loaded_cover() {
    let dir = tempfile::tempdir().unwrap();
    saved(&store(dir.path()));
    let loaded = load(&store(dir.path()), "/m").expect("a saved library");
    assert!(cover(&loaded[0]).is_some());
    assert_eq!(cover(&loaded[0]), cover(&loaded[1]));
}

#[test]
fn a_lost_cover_file_marks_its_tracks_changed() {
    let dir = tempfile::tempdir().unwrap();
    saved(&store(dir.path()));
    fs::remove_dir_all(dir.path().join("cache/embedded")).unwrap();
    let loaded = load(&store(dir.path()), "/m").expect("a saved library");
    let stamps: Vec<_> = loaded.iter().map(|e| e.stamp).collect();
    let changed = Stamp::default();
    assert_eq!(stamps, [changed, changed, stamp(3), stamp(4)]);
    assert!(loaded[0].track.is_some(), "the track itself is kept");
}

#[test]
fn a_lost_cover_can_be_read_from_the_file_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    saved(&store);
    let root = Path::new("/m");

    let mut covers = Covers::new();
    assert!(store.load(root, &IDS, &mut covers).is_some());
    assert!(covers[&KEY].is_some());

    fs::remove_dir_all(dir.path().join("cache/embedded")).unwrap();
    let mut covers = Covers::new();
    assert!(store.load(root, &IDS, &mut covers).is_some());
    // An entry of `None` would mean "can't be decoded, don't try".
    assert!(!covers.contains_key(&KEY));
}

#[test]
fn damaged_or_older_files_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    saved(&store);
    assert!(load(&store, "/m").is_some());

    let file = library_file(dir.path());
    let good = fs::read_to_string(&file).unwrap();
    let older = good.replacen("\"format\":1", "\"format\":0", 1);
    assert_ne!(older, good);
    [older.as_str(), &good[..20], ""]
        .into_iter()
        .for_each(|text| {
            fs::write(&file, text).unwrap();
            assert!(load(&store, "/m").is_none(), "{text:.40}");
        });
}

#[test]
fn a_file_for_another_folder_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    saved(&store);
    assert!(load(&store, "/m").is_some());
    let file = library_file(dir.path());
    let other = format!("{:016x}.json", fnv1a(b"/other"));
    fs::copy(&file, file.with_file_name(other)).unwrap();
    assert!(load(&store, "/other").is_none());
}

#[test]
fn without_folders_nothing_is_saved() {
    let store = Store::default();
    saved(&store);
    store.remember(Path::new("/m")).unwrap();
    assert!(load(&store, "/m").is_none());
    assert_eq!(store.last(), None);
}

#[test]
fn the_last_folder_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    assert_eq!(store.last(), None);
    ["/a", "/b c"].into_iter().for_each(|root| {
        store.remember(Path::new(root)).unwrap();
        assert_eq!(store.last(), Some(PathBuf::from(root)));
    });
}

/// Values published with the function.
#[test]
fn the_hash_never_changes() {
    assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a(b"foobar"), 0x8594_4171_f739_67e8);
}

/// Save one track from 1964 as `/m`.
fn save_1964(store: &Store) {
    let entry = full(1, None);
    let track = entry.track.clone().map(|t| Track {
        year: Some(1964),
        ..t
    });
    let entries = [Entry { track, ..entry }];
    store
        .save(Path::new("/m"), &entries, &Covers::new())
        .unwrap();
}

/// The year of the one track in `/m`. The outer `None`: nothing loads.
fn loaded_year(store: &Store) -> Option<Option<u16>> {
    Some(load(store, "/m")?.first()?.track.as_ref()?.year)
}

#[test]
fn the_year_comes_back_from_a_saved_library() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    save_1964(&store);
    assert_eq!(loaded_year(&store), Some(Some(1964)));
}

#[test]
fn a_library_saved_before_years_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    save_1964(&store);
    let file = library_file(dir.path());
    let text = fs::read_to_string(&file).unwrap();
    let older = text.replace(",\"year\":1964", "");
    assert_ne!(older, text, "the year was saved as expected");
    fs::write(&file, older).unwrap();
    assert_eq!(loaded_year(&store), Some(None));
}

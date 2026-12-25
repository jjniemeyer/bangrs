use bangrs_core::{AudioFormat, Track, TrackId};
use bangrs_scan::cover::Covers;
use bangrs_scan::{FilesystemScanner, ScanError, Scanner, format_of, read_year};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey};
use std::fs;
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

#[test]
fn scans_all_fixture_files() {
    let scanner = FilesystemScanner::default();
    let results: Vec<_> = scanner.scan(&fixtures_dir()).collect();
    // 7 fixtures: silence-1s.wav, sine-440-1s.mp3, sine-880-1s.flac,
    // tagless.wav, corrupt-tags.mp3, sine-550-1s.ogg, sine-660-1s-opus.ogg
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let err_count = results.iter().filter(|r| r.is_err()).count();
    assert_eq!(
        ok_count + err_count,
        7,
        "expected 7 total results, got {ok_count} ok + {err_count} err"
    );
    assert!(
        ok_count >= 6,
        "expected at least 6 scannable fixtures, got {ok_count}"
    );
}

#[test]
fn scan_returns_err_for_corrupt_tags() {
    let scanner = FilesystemScanner::default();
    let results: Vec<_> = scanner.scan(&fixtures_dir()).collect();
    assert!(
        results.iter().any(|r| r.is_err()),
        "corrupt-tags.mp3 must surface an Err"
    );
}

#[test]
fn consecutive_scans_do_not_collide() {
    let scanner = FilesystemScanner::new();
    let first: Vec<_> = scanner
        .scan(&fixtures_dir())
        .flatten()
        .map(|t| t.id)
        .collect();
    let second: Vec<_> = scanner
        .scan(&fixtures_dir())
        .flatten()
        .map(|t| t.id)
        .collect();
    let combined: std::collections::HashSet<_> =
        first.iter().chain(second.iter()).copied().collect();
    assert_eq!(
        combined.len(),
        first.len() + second.len(),
        "TrackIds collided across scans"
    );
}

#[test]
fn single_scan_assigns_unique_ids() {
    let scanner = FilesystemScanner::default();
    let ids: Vec<_> = scanner
        .scan(&fixtures_dir())
        .flatten()
        .map(|t| t.id)
        .collect();
    let set: std::collections::HashSet<_> = ids.iter().copied().collect();
    assert_eq!(set.len(), ids.len());
}

#[test]
fn default_constructor_starts_at_zero() {
    let scanner = FilesystemScanner::default();
    let ids: Vec<_> = scanner
        .scan(&fixtures_dir())
        .flatten()
        .map(|t| t.id)
        .collect();
    assert!(
        ids.contains(&bangrs_core::TrackId(0)),
        "fresh scanner must allocate from 0"
    );
}

fn copy_fixture(name: &str, to: &Path) {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::copy(fixtures_dir().join(name), to).unwrap();
}

fn garbage(to: &Path) {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::write(to, b"not audio").unwrap();
}

fn ok_and_err(root: &Path) -> (usize, usize) {
    let results: Vec<_> = FilesystemScanner::new().scan(root).collect();
    let ok = results.iter().filter(|r| r.is_ok()).count();
    (ok, results.len() - ok)
}

#[test]
fn skips_appledouble_files() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("sine-440-1s.mp3", &dir.path().join("sine.mp3"));
    garbage(&dir.path().join("._sine.mp3"));
    assert_eq!(ok_and_err(dir.path()), (1, 0));
}

#[test]
fn skips_macosx_folder() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("sine-440-1s.mp3", &dir.path().join("sine.mp3"));
    garbage(&dir.path().join("__MACOSX").join("sine.mp3"));
    assert_eq!(ok_and_err(dir.path()), (1, 0));
}

#[test]
fn junk_named_root_is_still_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("__MACOSX");
    copy_fixture("sine-440-1s.mp3", &root.join("sine.mp3"));
    assert_eq!(ok_and_err(&root), (1, 0));
}

#[test]
fn reads_track_and_disc_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sine.mp3");
    copy_fixture("sine-440-1s.mp3", &path);
    let mut tagged = lofty::read_from_path(&path).unwrap();
    let tag = tagged.primary_tag_mut().unwrap();
    tag.set_track(3);
    tag.set_disk(2);
    tagged.save_to_path(&path, WriteOptions::default()).unwrap();

    let track = FilesystemScanner::new()
        .scan(dir.path())
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(track.track_number, Some(3));
    assert_eq!(track.disc, Some(2));
}

#[test]
fn missing_numbers_are_none() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("tagless.wav", &dir.path().join("tagless.wav"));
    let track = FilesystemScanner::new()
        .scan(dir.path())
        .next()
        .unwrap()
        .unwrap();
    assert_eq!((track.track_number, track.disc), (None, None));
}

#[test]
fn walk_order_is_by_file_name() {
    let dir = tempfile::tempdir().unwrap();
    ["b.mp3", "a.mp3", "c.mp3"]
        .iter()
        .for_each(|n| copy_fixture("sine-440-1s.mp3", &dir.path().join(n)));
    let names: Vec<String> = FilesystemScanner::new()
        .scan(dir.path())
        .flatten()
        .map(|t| t.path.file_name().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["a.mp3", "b.mp3", "c.mp3"]);
}

/// The one track a scan of `dir` reads.
fn only_track(dir: &Path) -> Track {
    let tracks: Vec<Track> = FilesystemScanner::new().scan(dir).flatten().collect();
    assert_eq!(tracks.len(), 1, "expected exactly one readable track");
    tracks.into_iter().next().unwrap()
}

/// A copy of `fixture` in a fresh temp dir, with the album artist set.
fn with_album_artist(fixture: &str, name: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(fixture);
    copy_fixture(fixture, &path);
    let mut tagged = lofty::read_from_path(&path).unwrap();
    tagged
        .primary_tag_mut()
        .unwrap()
        .insert_text(ItemKey::AlbumArtist, name.into());
    tagged.save_to_path(&path, WriteOptions::default()).unwrap();
    dir
}

#[test]
fn reads_album_artist_from_id3() {
    let dir = with_album_artist("sine-440-1s.mp3", "The Band");
    assert_eq!(
        only_track(dir.path()).album_artist.as_deref(),
        Some("The Band")
    );
}

#[test]
fn reads_album_artist_from_vorbis_comments() {
    let dir = with_album_artist("sine-550-1s.ogg", "The Band");
    assert_eq!(
        only_track(dir.path()).album_artist.as_deref(),
        Some("The Band")
    );
}

#[test]
fn missing_album_artist_is_none() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("sine-440-1s.mp3", &dir.path().join("a.mp3"));
    assert_eq!(only_track(dir.path()).album_artist, None);
}

#[test]
fn format_comes_from_each_fixture() {
    [
        ("sine-440-1s.mp3", AudioFormat::MP3),
        ("sine-880-1s.flac", AudioFormat::FLAC),
        ("silence-1s.wav", AudioFormat::WAV),
        ("sine-550-1s.ogg", AudioFormat::VORBIS),
        ("sine-660-1s-opus.ogg", AudioFormat::OPUS),
    ]
    .into_iter()
    .for_each(|(fixture, format)| {
        let dir = tempfile::tempdir().unwrap();
        copy_fixture(fixture, &dir.path().join(fixture));
        assert_eq!(only_track(dir.path()).format, format, "{fixture}");
    });
}

#[test]
fn ogg_name_holds_vorbis_or_opus() {
    [
        ("sine-550-1s.ogg", AudioFormat::VORBIS),
        ("sine-660-1s-opus.ogg", AudioFormat::OPUS),
    ]
    .into_iter()
    .for_each(|(fixture, format)| {
        let dir = tempfile::tempdir().unwrap();
        copy_fixture(fixture, &dir.path().join("same-name.ogg"));
        assert_eq!(only_track(dir.path()).format, format, "{fixture}");
    });
}

#[test]
fn other_file_types_are_other() {
    [FileType::Speex, FileType::Aac, FileType::Mp4]
        .into_iter()
        .for_each(|ft| assert_eq!(format_of(ft), AudioFormat::OTHER, "{ft:?}"));
}

// ----- savedLibrary -----

#[test]
fn walk_lists_files_with_size_and_date() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.mp3");
    copy_fixture("sine-440-1s.mp3", &file);
    fs::write(dir.path().join("notes.txt"), b"text").unwrap();
    let walk = FilesystemScanner::new().walk(dir.path());
    assert_eq!(walk.files.len(), 1);
    let found = &walk.files[0];
    assert_eq!(found.file, file);
    assert_eq!(found.stamp.size, fs::metadata(&file).unwrap().len());
    assert!(found.stamp.modified > 0);
    assert!(walk.unreadable.is_empty());
}

/// Needs a normal user: root can read every folder.
#[cfg(unix)]
#[test]
fn walk_names_folders_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("sine-440-1s.mp3", &dir.path().join("a.mp3"));
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let mode = |m| fs::set_permissions(&locked, PermissionsExt::from_mode(m));
    mode(0o000).unwrap();
    let walk = FilesystemScanner::new().walk(dir.path());
    // Put it back first, so the folder can be deleted if this fails.
    mode(0o755).unwrap();
    assert_eq!(walk.files.len(), 1);
    assert_eq!(walk.unreadable, [locked]);
}

#[test]
fn read_keeps_a_known_id() {
    let scanner = FilesystemScanner::new();
    let dir = tempfile::tempdir().unwrap();
    copy_fixture("sine-440-1s.mp3", &dir.path().join("a.mp3"));
    let walk = scanner.walk(dir.path());
    let id = |known| {
        let read = scanner.read(&walk.files[0], known, &mut Covers::new());
        read.unwrap().id
    };
    assert_eq!(id(Some(TrackId(77))), TrackId(77));
    assert_eq!(id(None), TrackId(0), "a known ID uses up no new one");
}

#[test]
fn disk_errors_are_told_apart_from_damaged_files() {
    use std::io::{Error, ErrorKind};
    let read_error = |kind: ErrorKind| ScanError::TagRead {
        path: "/m/a.mp3".into(),
        source: Error::from(kind).into(),
    };
    assert!(read_error(ErrorKind::NotFound).is_disk_error());
    assert!(read_error(ErrorKind::PermissionDenied).is_disk_error());
    assert!(!read_error(ErrorKind::UnexpectedEof).is_disk_error());
    assert!(!ScanError::UnsupportedFormat("x".into()).is_disk_error());
}

#[test]
fn the_original_date_comes_before_the_date() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sine.mp3");
    copy_fixture("sine-440-1s.mp3", &path);
    let utf8 = camino::Utf8Path::from_path(&path).unwrap();
    let write = |key, date: &str| {
        let mut tagged = lofty::read_from_path(&path).unwrap();
        tagged
            .primary_tag_mut()
            .unwrap()
            .insert_text(key, date.into());
        tagged.save_to_path(&path, WriteOptions::default()).unwrap();
    };
    assert_eq!(read_year(utf8), None);
    write(ItemKey::RecordingDate, "1994-05-02");
    assert_eq!(read_year(utf8), Some(1994));
    write(ItemKey::OriginalReleaseDate, "1964");
    assert_eq!(read_year(utf8), Some(1964));
    assert_eq!(only_track(dir.path()).year, Some(1964));
}

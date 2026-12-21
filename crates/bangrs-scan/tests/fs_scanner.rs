use bangrs_scan::{FilesystemScanner, Scanner};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::Accessor;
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
    // 5 fixtures: silence-1s.wav, sine-440-1s.mp3, sine-880-1s.flac, tagless.wav, corrupt-tags.mp3
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let err_count = results.iter().filter(|r| r.is_err()).count();
    assert_eq!(
        ok_count + err_count,
        5,
        "expected 5 total results, got {ok_count} ok + {err_count} err"
    );
    assert!(
        ok_count >= 4,
        "expected at least 4 scannable fixtures, got {ok_count}"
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

use bangrs_scan::{FilesystemScanner, Scanner};
use std::path::PathBuf;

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

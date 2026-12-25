//! Comparing a known library with a walk.

use bangrs_core::{AudioFormat, Track, TrackId};
use bangrs_scan::plan::{Plan, Step, plan};
use bangrs_scan::{Entry, Found, Stamp, Walk};
use camino::Utf8PathBuf;
use std::time::Duration;

fn path(name: &str) -> Utf8PathBuf {
    Utf8PathBuf::from(format!("/m/{name}"))
}

fn stamp(size: u64, modified: u64) -> Stamp {
    Stamp { size, modified }
}

fn track(id: u64, name: &str) -> Track {
    Track {
        id: TrackId(id),
        path: path(name),
        title: name.into(),
        artist: None,
        album: None,
        duration: Duration::from_secs(1),
        sample_rate: 44_100,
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

/// Two tracks, `a/1` (ID 1) and `b/2` (ID 2), both stamped (1, 1).
fn known() -> Vec<Entry> {
    [(1, "a/1"), (2, "b/2")]
        .into_iter()
        .map(|(id, name)| Entry {
            path: path(name),
            stamp: stamp(1, 1),
            track: Some(track(id, name)),
        })
        .collect()
}

fn walk(files: &[(&str, Stamp)]) -> Walk {
    let files = files
        .iter()
        .map(|(name, stamp)| Found {
            file: path(name).into(),
            path: path(name),
            stamp: *stamp,
        })
        .collect();
    Walk {
        files,
        ..Walk::default()
    }
}

/// Each step as 'K' (keep) or 'R' (read), its path, and the track it has.
fn steps(plan: &Plan) -> Vec<(char, String, Option<u64>)> {
    let id = |t: &Option<Track>| t.as_ref().map(|t| t.id.0);
    plan.steps
        .iter()
        .map(|step| match step {
            Step::Keep(e) => ('K', e.path.to_string(), id(&e.track)),
            Step::Read(f, old) => ('R', f.path.to_string(), id(old)),
        })
        .collect()
}

fn keep(name: &str, id: u64) -> (char, String, Option<u64>) {
    ('K', path(name).to_string(), Some(id))
}

fn read(name: &str, id: Option<u64>) -> (char, String, Option<u64>) {
    ('R', path(name).to_string(), id)
}

const SAME: Stamp = Stamp {
    size: 1,
    modified: 1,
};

#[test]
fn unchanged_files_are_kept_unread() {
    let p = plan(known(), walk(&[("a/1", SAME), ("b/2", SAME)]), false);
    let p = p.unwrap();
    assert_eq!(steps(&p), [keep("a/1", 1), keep("b/2", 2)]);
    assert!(p.unchanged);
}

#[test]
fn a_new_size_or_date_is_read_again() {
    let files = [("a/1", stamp(2, 1)), ("b/2", stamp(1, 2))];
    let p = plan(known(), walk(&files), false).unwrap();
    assert_eq!(steps(&p), [read("a/1", Some(1)), read("b/2", Some(2))]);
    assert!(!p.unchanged);
}

#[test]
fn a_new_file_is_read() {
    let files = [("a/0", SAME), ("a/1", SAME), ("b/2", SAME)];
    let p = plan(known(), walk(&files), false).unwrap();
    let want = [read("a/0", None), keep("a/1", 1), keep("b/2", 2)];
    assert_eq!(steps(&p), want);
    assert!(!p.unchanged);
}

#[test]
fn a_missing_file_is_removed() {
    let p = plan(known(), walk(&[("b/2", SAME)]), false).unwrap();
    assert_eq!(steps(&p), [keep("b/2", 2)]);
    assert_eq!(p.removed, 1);
    assert!(!p.unchanged);
}

#[test]
fn a_missing_file_in_an_unreadable_folder_is_kept() {
    let walk = Walk {
        unreadable: vec!["/m/a".into()],
        ..walk(&[("b/2", SAME)])
    };
    let p = plan(known(), walk, false).unwrap();
    assert_eq!(steps(&p), [keep("b/2", 2), keep("a/1", 1)]);
    assert_eq!(p.removed, 0);
}

#[test]
fn a_missing_file_elsewhere_is_removed() {
    let walk = Walk {
        unreadable: vec!["/m/lost+found".into()],
        ..walk(&[("b/2", SAME)])
    };
    let p = plan(known(), walk, false).unwrap();
    assert_eq!(steps(&p), [keep("b/2", 2)]);
    assert_eq!(p.removed, 1);
}

#[test]
fn an_empty_folder_counts_as_unavailable() {
    assert!(plan(known(), walk(&[]), false).is_none());
    assert!(plan(known(), walk(&[]), true).is_none());
    assert!(plan(vec![], walk(&[]), false).is_some());
}

#[test]
fn reread_reads_everything() {
    let p = plan(known(), walk(&[("a/1", SAME), ("b/2", SAME)]), true);
    let p = p.unwrap();
    assert_eq!(steps(&p), [read("a/1", Some(1)), read("b/2", Some(2))]);
}

#[test]
fn a_failed_file_is_not_read_again_until_it_changes() {
    let failed = || {
        vec![Entry {
            path: path("a/1"),
            stamp: SAME,
            track: None,
        }]
    };
    let same = plan(failed(), walk(&[("a/1", SAME)]), false).unwrap();
    assert_eq!(steps(&same), [('K', "/m/a/1".into(), None)]);
    assert!(same.unchanged);
    let files = [("a/1", stamp(9, 9))];
    let changed = plan(failed(), walk(&files), false).unwrap();
    assert_eq!(steps(&changed), [read("a/1", None)]);
}

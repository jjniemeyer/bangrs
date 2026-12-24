//! `DiskCache` in a temporary folder.

mod common;

use bangrs_art::{DiskCache, Found, NONE_FOR};
use bangrs_core::ReleaseId;
use common::png;
use std::fs;
use std::time::{Duration, SystemTime};

const ID: ReleaseId = ReleaseId(1);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[test]
fn a_saved_cover_is_found() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("new/covers");
    let cache = DiskCache::new(Some(dir.clone()));
    cache.save(ID, &png(3, 2));
    let size = match cache.look(ID, SystemTime::now()) {
        Found::Cover(c) => Some(c.size()),
        _ => None,
    };
    assert_eq!(size, Some((3, 2)));
    let names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [format!("{ID}.img")], "no other file is left");
}

#[test]
fn no_cover_is_believed_for_30_days() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = DiskCache::new(Some(tmp.path().into()));
    cache.save_none(ID);
    let now = SystemTime::now();
    assert_eq!(cache.look(ID, now), Found::NoCover);
    assert_eq!(cache.look(ID, now + NONE_FOR - DAY), Found::NoCover);
    assert_eq!(cache.look(ID, now + NONE_FOR + DAY), Found::Unknown);
}

#[test]
fn a_broken_picture_is_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    // Written directly, because red's `save` writes nothing.
    let file = tmp.path().join(format!("{ID}.img"));
    fs::write(&file, b"not a picture").unwrap();
    let cache = DiskCache::new(Some(tmp.path().into()));
    assert_eq!(cache.look(ID, SystemTime::now()), Found::Unknown);
    assert!(!file.exists());
}

#[test]
fn without_a_usable_folder_nothing_breaks() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("file");
    fs::write(&file, b"").unwrap();
    [None, Some(file.join("covers"))]
        .into_iter()
        .for_each(|dir| {
            let cache = DiskCache::new(dir);
            cache.save(ID, &png(1, 1));
            cache.save_none(ID);
            assert_eq!(cache.look(ID, SystemTime::now()), Found::Unknown);
        });
}

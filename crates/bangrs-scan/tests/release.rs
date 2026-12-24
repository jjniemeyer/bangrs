//! The MusicBrainz release ID in a file's tag.

use bangrs_core::Track;
use bangrs_scan::{FilesystemScanner, Scanner};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::id3::v2::Id3v2Tag;
use lofty::tag::{ItemKey, Tag, TagExt, TagType};
use std::fs;
use std::path::Path;

/// Copy a fixture to `to` and write `id` as its release ID.
fn with_release(fixture: &str, to: &Path, id: &str) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    fs::copy(from, to).unwrap();
    let mut file = lofty::read_from_path(to).unwrap();
    let mut tag = file
        .primary_tag()
        .cloned()
        .unwrap_or_else(|| Tag::new(file.primary_tag_type()));
    match tag.tag_type() {
        // lofty drops this key when it turns a `Tag` into ID3v2, so write
        // the frame itself, named as MusicBrainz Picard names it.
        TagType::Id3v2 => {
            let mut id3 = Id3v2Tag::from(tag);
            id3.insert_user_text("MusicBrainz Album Id".into(), id.into());
            id3.save_to_path(to, WriteOptions::default()).unwrap();
        }
        _ => {
            assert!(tag.insert_text(ItemKey::MusicBrainzReleaseId, id.into()));
            file.insert_tag(tag);
            file.save_to_path(to, WriteOptions::default()).unwrap();
        }
    }
}

fn scan(dir: &Path) -> Vec<Track> {
    FilesystemScanner::new()
        .scan(dir)
        .map(|r| r.unwrap())
        .collect()
}

#[test]
fn reads_release_ids_from_mp3_flac_and_ogg() {
    let id = "00a1b2c3-d4e5-4f60-8a9b-0c1d2e3f4a5b";
    let dir = tempfile::tempdir().unwrap();
    [
        ("sine-440-1s.mp3", "a.mp3"),
        ("sine-880-1s.flac", "b.flac"),
        ("sine-550-1s.ogg", "c.ogg"),
    ]
    .iter()
    .for_each(|(f, n)| with_release(f, &dir.path().join(n), id));
    let tracks = scan(dir.path());
    assert_eq!(tracks.len(), 3);
    tracks.iter().for_each(|t| {
        let read = t.release.map(|r| r.to_string());
        assert_eq!(read.as_deref(), Some(id), "{}", t.path);
    });
}

#[test]
fn a_bad_release_id_still_loads_the_track() {
    let dir = tempfile::tempdir().unwrap();
    with_release("sine-440-1s.mp3", &dir.path().join("a.mp3"), "../nope");
    let t = scan(dir.path());
    assert_eq!((t.len(), t[0].release), (1, None));
}

use bangrs_core::Track;
use bangrs_scan::cover::decode_cover;
use bangrs_scan::{FilesystemScanner, Scanner};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::Tag;
use std::fs;
use std::io::Cursor;
use std::path::Path;

fn png(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(colour));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::from(img)
        .write_to(&mut out, ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// Copy a fixture to `to` and embed `pictures` in its tag, in order.
fn with_pictures(fixture: &str, to: &Path, pictures: &[(PictureType, Vec<u8>)]) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    fs::copy(from, to).unwrap();
    let mut file = lofty::read_from_path(to).unwrap();
    let mut tag = file
        .primary_tag()
        .cloned()
        .unwrap_or_else(|| Tag::new(file.primary_tag_type()));
    pictures.iter().for_each(|(kind, data)| {
        tag.push_picture(
            Picture::unchecked(data.clone())
                .pic_type(*kind)
                .mime_type(MimeType::Png)
                .build(),
        )
    });
    file.insert_tag(tag);
    file.save_to_path(to, WriteOptions::default()).unwrap();
}

fn scan(dir: &Path) -> Vec<Track> {
    FilesystemScanner::new()
        .scan(dir)
        .map(|r| r.unwrap())
        .collect()
}

const FRONT: PictureType = PictureType::CoverFront;

#[test]
fn reads_covers_from_mp3_flac_and_ogg() {
    let dir = tempfile::tempdir().unwrap();
    [
        ("sine-440-1s.mp3", "a.mp3"),
        ("sine-880-1s.flac", "b.flac"),
        ("sine-550-1s.ogg", "c.ogg"),
    ]
    .iter()
    .for_each(|(f, n)| with_pictures(f, &dir.path().join(n), &[(FRONT, png(2, 2, [9, 8, 7]))]));
    let tracks = scan(dir.path());
    assert_eq!(tracks.len(), 3);
    tracks.iter().for_each(|t| {
        let c = t.cover.as_ref().unwrap();
        assert_eq!(c.size(), (2, 2), "{}", t.path);
        assert_eq!(c.rgba()[..4], [9, 8, 7, 255], "{}", t.path);
    });
}

#[test]
fn same_picture_is_one_cover() {
    let dir = tempfile::tempdir().unwrap();
    [("a", [1, 1, 1]), ("b", [1, 1, 1]), ("c", [2, 2, 2])]
        .iter()
        .for_each(|(n, rgb)| {
            with_pictures(
                "sine-440-1s.mp3",
                &dir.path().join(format!("{n}.mp3")),
                &[(FRONT, png(2, 2, *rgb))],
            )
        });
    let t = scan(dir.path());
    assert!(t[0].cover.is_some());
    assert_eq!(t[0].cover, t[1].cover);
    assert_ne!(t[0].cover, t[2].cover);
}

#[test]
fn front_cover_wins() {
    let dir = tempfile::tempdir().unwrap();
    with_pictures(
        "sine-880-1s.flac",
        &dir.path().join("a.flac"),
        &[
            (PictureType::CoverBack, png(3, 3, [0; 3])),
            (FRONT, png(2, 2, [0; 3])),
        ],
    );
    let t = scan(dir.path());
    assert_eq!(t[0].cover.as_ref().unwrap().size(), (2, 2));
}

#[test]
fn no_picture_is_none() {
    let dir = tempfile::tempdir().unwrap();
    with_pictures("sine-440-1s.mp3", &dir.path().join("a.mp3"), &[]);
    assert_eq!(scan(dir.path())[0].cover, None);
}

#[test]
fn broken_picture_still_loads_the_track() {
    let dir = tempfile::tempdir().unwrap();
    with_pictures(
        "sine-440-1s.mp3",
        &dir.path().join("a.mp3"),
        &[(FRONT, b"not a picture".to_vec())],
    );
    let t = scan(dir.path());
    assert_eq!((t.len(), t[0].cover.clone()), (1, None));
}

#[test]
fn large_covers_shrink_and_small_ones_stay() {
    [
        ((1000, 500), (256, 128)),
        ((100, 1000), (26, 256)),
        ((10, 20), (10, 20)),
    ]
    .iter()
    .for_each(|((w, h), want)| {
        let c = decode_cover(&png(*w, *h, [0; 3])).unwrap();
        assert_eq!(c.size(), *want);
    });
}

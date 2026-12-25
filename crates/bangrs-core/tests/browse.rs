//! Grouping, format choice and the folder tree, on made-up libraries.

use bangrs_core::browse::{by_artist, choose, default_format, folder_tree, group, library_formats};
use bangrs_core::{AudioFormat, Track, TrackId};
use camino::Utf8Path;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const MP3: AudioFormat = AudioFormat::MP3;
const VORBIS: AudioFormat = AudioFormat::VORBIS;
const FLAC: AudioFormat = AudioFormat::FLAC;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A tagged track in `/m/{dir}`, titled `s{n}`, with a length unique to
/// its track number.
fn t(
    dir: &str,
    format: AudioFormat,
    artist: &str,
    album: &str,
    disc: Option<u32>,
    n: u32,
) -> Track {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    Track {
        id: TrackId(id),
        path: Utf8Path::new("/m").join(dir).join(format!("{id}.audio")),
        title: format!("s{n}"),
        artist: Some(artist.into()),
        album: Some(album.into()),
        duration: Duration::from_millis(1000 + u64::from(n)),
        sample_rate: 44_100,
        channels: 2,
        replay_gain_db: None,
        disc,
        track_number: Some(n),
        album_artist: None,
        format,
        cover: None,
        release: None,
        year: None,
    }
}

/// Album "X" by "A", disc 1, in `/m/{dir}`.
fn al(dir: &str, format: AudioFormat, n: RangeInclusive<u32>) -> Vec<Track> {
    n.map(|n| t(dir, format, "A", "X", Some(1), n)).collect()
}

/// (disc, track) of each id, looked up in `all`.
fn numbers(all: &[Track], ids: &[TrackId]) -> Vec<(u32, u32)> {
    ids.iter()
        .filter_map(|id| all.iter().find(|t| t.id == *id))
        .map(|t| (t.disc.unwrap_or(0), t.track_number.unwrap_or(0)))
        .collect()
}

fn ids(tracks: &[Track]) -> Vec<TrackId> {
    tracks.iter().map(|t| t.id).collect()
}

// ----- Albums and formats -----

#[test]
fn three_formats_one_album() {
    let v = [
        al("a", MP3, 1..=3),
        al("b", VORBIS, 1..=3),
        al("c", FLAC, 1..=3),
    ]
    .concat();
    let g = group(&v);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].tracks.len(), 3);
    [MP3, VORBIS, FLAC].into_iter().for_each(|f| {
        let (chosen, list) = choose(&g[0].tracks, Some(f)).unwrap();
        assert_eq!((chosen, list.len()), (f, 3));
    });
}

#[test]
fn formats_side_by_side_are_one_album() {
    let v = [al("a", MP3, 1..=3), al("a", FLAC, 1..=3)].concat();
    let g = group(&v);
    assert_eq!(g.len(), 1);
    assert_eq!(choose(&g[0].tracks, Some(FLAC)).unwrap().1.len(), 3);
}

#[test]
fn missing_tracks_never_mix_formats() {
    let mp3 = al("a", MP3, 1..=2);
    let v = [mp3.clone(), al("b", FLAC, 1..=5)].concat();
    let g = group(&v);
    let (chosen, list) = choose(&g[0].tracks, Some(MP3)).unwrap();
    assert_eq!(chosen, MP3);
    assert_eq!(list, ids(&mp3).as_slice());
}

#[test]
fn preference_falls_back_to_most_tracks() {
    let v = [al("a", VORBIS, 1..=3), al("b", FLAC, 1..=2)].concat();
    let g = group(&v);
    assert_eq!(choose(&g[0].tracks, Some(MP3)).unwrap().0, VORBIS);
    assert_eq!(choose(&g[0].tracks, None).unwrap().0, VORBIS);
}

#[test]
fn cd_folders_merge_in_disc_order() {
    let v: Vec<Track> = [2, 1]
        .into_iter()
        .flat_map(|d| {
            [2, 1]
                .into_iter()
                .map(move |n| t(&format!("X/CD{d}"), FLAC, "A", "X", Some(d), n))
        })
        .collect();
    let g = group(&v);
    assert_eq!(g.len(), 1);
    assert_eq!(
        numbers(&v, &g[0].tracks[&FLAC]),
        [(1, 1), (1, 2), (2, 1), (2, 2)]
    );
}

#[test]
fn cd_folders_without_disc_tags_stay_apart() {
    let v = vec![
        t("X/CD1", FLAC, "A", "X", None, 1),
        t("X/CD2", FLAC, "A", "X", None, 1),
    ];
    assert_eq!(group(&v).len(), 2);
}

#[test]
fn two_editions_stay_apart() {
    let v = [al("orig", FLAC, 1..=3), al("remaster", FLAC, 1..=4)].concat();
    assert_eq!(group(&v).len(), 2);
}

#[test]
fn copies_hidden_but_not_different_or_zero_length() {
    let a = t("a", VORBIS, "A", "X", Some(1), 1);
    let b = Track {
        duration: Duration::from_millis(9),
        ..a.clone()
    };
    let z = Track {
        duration: Duration::ZERO,
        ..t("a", VORBIS, "A", "X", Some(1), 2)
    };
    let g = group(&[a.clone(), a, b, z.clone(), z]);
    assert_eq!(g[0].tracks[&VORBIS].len(), 4);
}

#[test]
fn unnumbered_tracks_are_kept_and_sort_last() {
    let first = t("a", MP3, "A", "X", Some(1), 1);
    let loose = Track {
        track_number: None,
        ..t("a", MP3, "A", "X", Some(1), 2)
    };
    let v = vec![loose.clone(), loose.clone(), first.clone()];
    let g = group(&v);
    assert_eq!(g[0].tracks[&MP3], vec![first.id, loose.id, loose.id]);
}

// ----- Artists -----

#[test]
fn mixed_artists_are_various() {
    let v = vec![
        t("a", MP3, "P", "X", Some(1), 1),
        t("a", MP3, "Q", "X", Some(1), 2),
    ];
    assert_eq!(group(&v)[0].artist.name, "Various Artists");
}

#[test]
fn feat_artists_become_various() {
    let v = vec![
        t("a", MP3, "A", "X", Some(1), 1),
        t("a", MP3, "A feat. B", "X", Some(1), 2),
    ];
    assert_eq!(group(&v)[0].artist.name, "Various Artists");
}

#[test]
fn case_variants_are_one_artist() {
    let v = vec![
        t("a", MP3, "Rage Against The Machine", "X", Some(1), 1),
        t("a", MP3, "Rage against the machine", "X", Some(1), 2),
    ];
    let g = group(&v);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].artist.key, "rageagainstthemachine");
}

#[test]
fn album_artist_wins_over_track_artists() {
    let v: Vec<Track> = ["P", "Q"]
        .into_iter()
        .zip(1..)
        .map(|(artist, n)| Track {
            album_artist: Some("The Band".into()),
            ..t("a", MP3, artist, "X", Some(1), n)
        })
        .collect();
    assert_eq!(group(&v)[0].artist.name, "The Band");
}

#[test]
fn various_and_va_tags_join_various_artists() {
    let tagged = |dir: &str, album: &str, album_artist: &str| Track {
        album_artist: Some(album_artist.into()),
        ..t(dir, MP3, "P", album, Some(1), 1)
    };
    let v = vec![
        tagged("a", "Jazz", "Various"),
        tagged("b", "Soul", "VA"),
        tagged("c", "Funk", "Various Artists"),
    ];
    let g = group(&v);
    assert_eq!(g.len(), 3);
    assert!(g.iter().all(|a| a.artist.name == "Various Artists"));
    assert_eq!(by_artist(&g).len(), 1);
}

#[test]
fn untagged_folders_stay_apart() {
    let untagged = |dir: &str| Track {
        artist: None,
        album: None,
        track_number: None,
        ..t(dir, AudioFormat::WAV, "", "", None, 1)
    };
    let g = group(&[untagged("a"), untagged("b")]);
    assert_eq!(g.len(), 2);
    assert!(g.iter().all(|a| a.artist.name == "Unknown Artist"));
    assert!(g.iter().all(|a| a.title == "Unknown Album"));
}

// ----- Titles and order -----

#[test]
fn punctuation_only_titles_stay_distinct() {
    let v = vec![
        t("a", MP3, "A", "( )", Some(1), 1),
        t("b", MP3, "A", "+", Some(1), 1),
    ];
    assert_eq!(group(&v).len(), 2);
}

#[test]
fn album_title_is_trimmed() {
    let v = vec![
        t("a", MP3, "A", " Essential Jazz", Some(1), 1),
        t("a", MP3, "A", "Essential Jazz", Some(1), 2),
    ];
    let g = group(&v);
    assert_eq!(g.len(), 1);
    assert_eq!(g[0].title, "Essential Jazz");
}

#[test]
fn albums_come_in_artist_then_title_order() {
    let v = vec![
        t("1", MP3, "zed", "B", Some(1), 1),
        t("2", MP3, "Abba", "Y", Some(1), 1),
        t("3", MP3, "abba", "x", Some(1), 1),
    ];
    let order: Vec<(String, String)> = group(&v)
        .into_iter()
        .map(|a| (a.artist.key, a.title))
        .collect();
    assert_eq!(
        order,
        [("abba", "x"), ("abba", "Y"), ("zed", "B")].map(|(a, b)| (a.to_string(), b.to_string()))
    );
}

#[test]
fn by_artist_groups_albums_in_title_order() {
    let v = vec![
        t("1", MP3, "Zed", "Z1", Some(1), 1),
        t("2", MP3, "ABBA", "Waterloo", Some(1), 1),
        t("3", MP3, "abba", "Arrival", Some(1), 1),
    ];
    let albums = group(&v);
    let shelf: Vec<(String, Vec<&str>)> = by_artist(&albums)
        .into_iter()
        .map(|(artist, albums)| {
            let titles = albums.iter().map(|a| a.title.as_str()).collect();
            (artist.key.clone(), titles)
        })
        .collect();
    assert_eq!(
        shelf,
        vec![
            ("abba".to_string(), vec!["Arrival", "Waterloo"]),
            ("zed".to_string(), vec!["Z1"]),
        ]
    );
}

// ----- Library-wide formats -----

#[test]
fn library_formats_in_label_order() {
    let v = [
        al("a", VORBIS, 1..=1),
        al("b", MP3, 1..=1),
        al("c", FLAC, 1..=1),
    ]
    .concat();
    assert_eq!(library_formats(&v), vec![FLAC, MP3, VORBIS]);
}

#[test]
fn default_format_is_most_common() {
    let v = [al("a", MP3, 1..=2), al("b", VORBIS, 1..=3)].concat();
    assert_eq!(default_format(&v), Some(VORBIS));
}

#[test]
fn default_format_tie_goes_to_first_label() {
    let v = [al("a", VORBIS, 1..=2), al("b", MP3, 1..=2)].concat();
    assert_eq!(default_format(&v), Some(MP3));
    assert_eq!(default_format(&[]), None);
}

// ----- Folder tree -----

fn root() -> &'static Utf8Path {
    Utf8Path::new("/m")
}

fn names(f: &bangrs_core::browse::Folder) -> Vec<&str> {
    f.children.iter().map(|c| c.name.as_str()).collect()
}

#[test]
fn folder_tree_is_relative_to_root() {
    let v = [al("Cream/Gears", MP3, 1..=1), al("Cream/Fresh", MP3, 1..=1)].concat();
    let tree = folder_tree(&v, root());
    assert_eq!(tree.name, "");
    assert_eq!(names(&tree), ["Cream"]);
    assert_eq!(names(&tree.children[0]), ["Fresh", "Gears"]);
}

#[test]
fn folder_children_sort_ignoring_case() {
    let v = [al("beta", MP3, 1..=1), al("Alpha", MP3, 1..=1)].concat();
    assert_eq!(names(&folder_tree(&v, root())), ["Alpha", "beta"]);
}

#[test]
fn same_name_chain_shows_once() {
    let v = al("Life/Life", MP3, 1..=2);
    let tree = folder_tree(&v, root());
    assert_eq!(names(&tree), ["Life"]);
    assert_eq!(tree.children[0].tracks[&MP3], ids(&v));
}

#[test]
fn single_child_chain_joins_names() {
    let v = [al("Cream/Gears", MP3, 1..=1), al("Zappa/Sheik", MP3, 1..=1)].concat();
    let tree = folder_tree(&v, root());
    assert_eq!(names(&tree), ["Cream/Gears", "Zappa/Sheik"]);
}

#[test]
fn folder_with_tracks_does_not_collapse() {
    let v = [al("A", MP3, 1..=1), al("A/Bonus", MP3, 1..=1)].concat();
    let tree = folder_tree(&v, root());
    assert_eq!(names(&tree), ["A"]);
    assert_eq!(names(&tree.children[0]), ["Bonus"]);
}

#[test]
fn folder_shows_preferred_format_side_by_side() {
    let mp3 = al("A", MP3, 1..=2);
    let flac = al("A", FLAC, 1..=2);
    let tree = folder_tree(&[mp3.clone(), flac.clone()].concat(), root());
    let tracks = &tree.children[0].tracks;
    assert_eq!(choose(tracks, Some(FLAC)).unwrap().1, ids(&flac).as_slice());
    assert_eq!(choose(tracks, Some(MP3)).unwrap().1, ids(&mp3).as_slice());
}

#[test]
fn folder_of_another_format_still_shows() {
    let v = al("A", VORBIS, 1..=2);
    let tree = folder_tree(&v, root());
    assert_eq!(
        choose(&tree.children[0].tracks, Some(MP3)),
        Some((VORBIS, ids(&v).as_slice()))
    );
}

#[test]
fn folder_hides_copies() {
    let a = t("A", VORBIS, "A", "X", Some(1), 1);
    let tree = folder_tree(&[a.clone(), a.clone()], root());
    assert_eq!(tree.children[0].tracks[&VORBIS], vec![a.id]);
}

#[test]
fn tracks_in_root_and_outside_it_sit_in_root() {
    let inside = t("", MP3, "A", "X", Some(1), 1);
    let outside = Track {
        path: "/elsewhere/x.mp3".into(),
        ..t("", MP3, "A", "X", Some(1), 2)
    };
    let tree = folder_tree(&[inside.clone(), outside.clone()], root());
    assert!(tree.children.is_empty());
    assert_eq!(tree.tracks[&MP3], vec![inside.id, outside.id]);
}

// ----- the heading -----

use bangrs_core::Heading;
use bangrs_core::browse::heading;
use std::collections::HashMap;

/// Track `n` in `/m/Folder`, on `album`, by `artist`, `secs` long.
fn h(n: u32, artist: &str, album: &str, secs: u64) -> Track {
    Track {
        duration: Duration::from_secs(secs),
        ..t("Folder", MP3, artist, album, None, n)
    }
}

fn head(tracks: &[Track]) -> Heading {
    let listed: Vec<&Track> = tracks.iter().collect();
    heading(&listed, &HashMap::new()).expect("a heading")
}

#[test]
fn the_heading_uses_the_shared_album_tag() {
    let got = head(&[h(1, "A", "X", 100), h(2, "A", "X", 90)]);
    let want = Heading {
        title: "X".into(),
        artist: "A".into(),
        details: "2 tracks · 3 min".into(),
    };
    assert_eq!(got, want);
    assert_eq!(heading(&[], &HashMap::new()), None);
}

#[test]
fn the_heading_falls_back_to_the_folder_name() {
    let got = head(&[h(1, "A", "X", 60), h(2, "A", "Y", 60)]);
    assert_eq!(got.title, "Folder");
}

#[test]
fn mixed_artists_read_various_artists() {
    let got = head(&[h(1, "A", "X", 60), h(2, "B", "X", 60)]);
    assert_eq!(got.artist, "Various Artists");
}

#[test]
fn the_year_shows_only_when_all_tracks_agree() {
    let with = |years: [Option<u16>; 2]| {
        let tracks: Vec<Track> = years
            .into_iter()
            .zip(1..)
            .map(|(year, n)| Track {
                year,
                ..h(n, "A", "X", 60)
            })
            .collect();
        head(&tracks).details
    };
    assert_eq!(with([Some(1964), Some(1964)]), "1964 · 2 tracks · 2 min");
    assert_eq!(with([Some(1964), Some(1965)]), "2 tracks · 2 min");
    assert_eq!(with([Some(1964), None]), "2 tracks · 2 min");
}

#[test]
fn an_hour_or_more_shows_hours() {
    let got = head(&[h(1, "A", "X", 3600), h(2, "A", "X", 720)]);
    assert_eq!(got.details, "2 tracks · 1 h 12 min");
}

#[test]
fn one_track_is_not_plural() {
    assert_eq!(head(&[h(1, "A", "X", 5)]).details, "1 track · 1 min");
}

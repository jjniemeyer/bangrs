//! Albums, artists and folders, built from the scanned tracks.
//!
//! Everything here is a pure function over `&[Track]`. Nothing is cached:
//! grouping a 2 000-track library takes a few milliseconds, so callers run
//! it again whenever the library changes.

use crate::library::{AudioFormat, Track, TrackId};
use camino::Utf8Path;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

/// Track ids per format, each list in disc and track order with copies
/// hidden.
pub type Formats = BTreeMap<AudioFormat, Vec<TrackId>>;

/// An album's artist: the key albums are grouped by (lowercase, no
/// punctuation) and the name shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artist {
    pub key: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Album {
    pub artist: Artist,
    pub title: String,
    pub tracks: Formats,
}

/// One folder under the library root. A folder with no tracks and only
/// one subfolder is merged with it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Folder {
    /// The shown name. The root's name is empty.
    pub name: String,
    /// Subfolders, in name order ignoring case.
    pub children: Vec<Folder>,
    /// The tracks directly in this folder.
    pub tracks: Formats,
}

/// The tracks to show and play: the preferred format if there is one and
/// it is present, otherwise the format with the most tracks. `None` only
/// when `formats` is empty.
pub fn choose(
    formats: &Formats,
    preferred: Option<AudioFormat>,
) -> Option<(AudioFormat, &[TrackId])> {
    preferred
        .filter(|f| formats.contains_key(f))
        .or_else(|| most_tracks(formats.iter()))
        .map(|f| (f, formats[&f].as_slice()))
}

/// The text above the track list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Heading {
    pub title: String,
    pub artist: String,
    pub details: String,
}

/// The heading for the listed tracks. `None` when none are listed.
/// `found` holds years read after the scan.
pub fn heading(tracks: &[&Track], found: &HashMap<TrackId, Option<u16>>) -> Option<Heading> {
    let year_of = |t: &&Track| t.year.or_else(|| found.get(&t.id).copied().flatten());
    let folder = tracks.first()?.path.parent().and_then(|d| d.file_name());
    let albums = names(tracks, |t| &t.album);
    let title = match albums.len() {
        1 => albums.into_values().next(),
        _ => folder,
    };
    let years: BTreeSet<Option<u16>> = tracks.iter().map(year_of).collect();
    let year = match years.len() {
        1 => years.into_iter().flatten().next(),
        _ => None,
    };
    let count = match tracks.len() {
        1 => "1 track".to_string(),
        n => format!("{n} tracks"),
    };
    let length = length_text(tracks.iter().map(|t| t.duration).sum());
    let details: Vec<String> = year
        .map(|y| y.to_string())
        .into_iter()
        .chain([count, length])
        .collect();
    Some(Heading {
        title: title.unwrap_or_default().to_string(),
        artist: artist_of(tracks).name,
        details: details.join(" · "),
    })
}

/// To the nearest minute, and at least one.
fn length_text(total: Duration) -> String {
    let minutes = ((total.as_secs() + 30) / 60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Group tracks into albums, in artist then title order.
pub fn group(tracks: &[Track]) -> Vec<Album> {
    let per_folder = group_by(tracks.iter().map(|t| {
        let album_key = clean(&t.album).map(norm).unwrap_or_default();
        ((folder_of(t), album_key), t)
    }));
    let same_album = group_by(
        per_folder
            .into_iter()
            .map(|((dir, album_key), v)| unit(dir, album_key, v)),
    );
    // Merge folders unless one format would then hold a disc twice.
    same_album
        .into_values()
        .flat_map(|units| match clashes(&units) {
            true => units.into_iter().map(|u| vec![u]).collect(),
            false => vec![units],
        })
        .map(album)
        .collect()
}

/// Albums per artist, in artist order, each artist's albums in title
/// order. Both orders ignore case and punctuation.
pub fn by_artist(albums: &[Album]) -> Vec<(&Artist, Vec<&Album>)> {
    group_by(albums.iter().map(|a| (a.artist.key.as_str(), a)))
        .into_values()
        .map(|mut v| {
            v.sort_by_key(|a| norm(&a.title));
            (&v[0].artist, v)
        })
        .collect()
}

/// Every format in the library, in label order.
pub fn library_formats(tracks: &[Track]) -> Vec<AudioFormat> {
    tracks
        .iter()
        .map(|t| t.format)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The format with the most tracks. Ties go to the first label.
pub fn default_format(tracks: &[Track]) -> Option<AudioFormat> {
    most_tracks(group_by(tracks.iter().map(|t| (t.format, ()))).iter())
}

/// The folder tree under `root`, from each track's folder. A track outside
/// `root` counts as directly in it.
pub fn folder_tree(tracks: &[Track], root: &Utf8Path) -> Folder {
    let entries = tracks
        .iter()
        .map(|t| {
            let parts = t
                .path
                .parent()
                .and_then(|dir| dir.strip_prefix(root).ok())
                .map(|rel| rel.iter().map(str::to_string).collect())
                .unwrap_or_default();
            (parts, t)
        })
        .collect();
    let root = folder(String::new(), entries);
    Folder {
        children: root.children.into_iter().map(collapse).collect(),
        ..root
    }
}

/// Lowercase and drop punctuation. Names made only of punctuation, such
/// as "( )", keep their symbols so they stay distinct.
fn norm(s: &str) -> String {
    let letters: String = s
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    Some(letters)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| s.trim().to_lowercase())
}

/// A tag with surrounding space removed. Blank counts as missing.
fn clean(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn folder_of(t: &Track) -> String {
    t.path.parent().map(|p| p.to_string()).unwrap_or_default()
}

/// Collect `(key, value)` pairs into one list per key, in key order.
fn group_by<K: Ord, V>(pairs: impl IntoIterator<Item = (K, V)>) -> BTreeMap<K, Vec<V>> {
    pairs.into_iter().fold(BTreeMap::new(), |mut map, (k, v)| {
        map.entry(k).or_insert_with(Vec::new).push(v);
        map
    })
}

/// The format with the longest list. Ties go to the first label.
fn most_tracks<'a, V: 'a>(
    lists: impl Iterator<Item = (&'a AudioFormat, &'a Vec<V>)>,
) -> Option<AudioFormat> {
    lists
        .max_by_key(|(f, v)| (v.len(), std::cmp::Reverse(**f)))
        .map(|(f, _)| *f)
}

/// Existing "Various", "Various Artists" and "VA" tags.
fn is_various(key: &str) -> bool {
    matches!(key, "various" | "variousartists" | "va")
}

fn various() -> Artist {
    Artist {
        key: "various".into(),
        name: "Various Artists".into(),
    }
}

/// Distinct names in one tag field, keyed by their normalized form.
fn names<'a>(
    tracks: &[&'a Track],
    field: fn(&Track) -> &Option<String>,
) -> BTreeMap<String, &'a str> {
    tracks
        .iter()
        .filter_map(|t| clean(field(t)))
        .map(|a| (norm(a), a))
        .collect()
}

/// The album artist if there is exactly one. Otherwise the track artist
/// if there is one, "Various Artists" if there are several, and "Unknown
/// Artist" if there is none.
fn artist_of(tracks: &[&Track]) -> Artist {
    let album_artists = names(tracks, |t| &t.album_artist);
    let artists = names(tracks, |t| &t.artist);
    let only = |m: &BTreeMap<String, &str>| {
        m.iter()
            .map(|(k, n)| Artist {
                key: k.clone(),
                name: n.to_string(),
            })
            .next()
    };
    let artist = match (album_artists.len(), artists.len()) {
        (1, _) => only(&album_artists),
        (0, 1) => only(&artists),
        (0, 0) => Some(Artist {
            key: String::new(),
            name: "Unknown Artist".into(),
        }),
        _ => None,
    };
    match artist {
        Some(a) if !is_various(&a.key) => a,
        _ => various(),
    }
}

/// One album title inside one folder, before folders are merged.
struct Unit<'a> {
    artist: Artist,
    title: String,
    tracks: Vec<&'a Track>,
}

/// Artist key, album key, and the folder for untagged albums.
type Key = (String, String, String);

fn unit<'a>(dir: String, album_key: String, tracks: Vec<&'a Track>) -> (Key, Unit<'a>) {
    let artist = artist_of(&tracks);
    let title = tracks
        .iter()
        .find_map(|t| clean(&t.album))
        .unwrap_or("Unknown Album")
        .to_string();
    // Untagged albums never merge across folders.
    let scope = match album_key.is_empty() {
        true => dir,
        false => String::new(),
    };
    let key = (artist.key.clone(), album_key, scope);
    let unit = Unit {
        artist,
        title,
        tracks,
    };
    (key, unit)
}

/// Merging would put the same disc twice into one format.
fn clashes(units: &[Unit<'_>]) -> bool {
    let discs: Vec<(AudioFormat, u32)> = units
        .iter()
        .flat_map(|u| {
            u.tracks
                .iter()
                .map(|t| (t.format, t.disc.unwrap_or(1)))
                .collect::<BTreeSet<_>>()
        })
        .collect();
    discs.iter().collect::<BTreeSet<_>>().len() < discs.len()
}

fn same_recording(a: &Track, b: &Track) -> bool {
    a.disc == b.disc
        && a.track_number == b.track_number
        && a.duration == b.duration
        && norm(&a.title) == norm(&b.title)
}

/// Sort by disc and track, then hide copies. A track without a number or
/// with a zero length is never a copy: zero means the length is unknown.
fn in_order_without_copies(mut tracks: Vec<&Track>) -> Vec<TrackId> {
    tracks.sort_by_key(|t| (t.disc.unwrap_or(1), t.track_number.unwrap_or(u32::MAX)));
    tracks
        .iter()
        .enumerate()
        .filter(|(i, t)| {
            t.track_number.is_none()
                || t.duration.is_zero()
                || !tracks[..*i].iter().any(|e| same_recording(e, t))
        })
        .map(|(_, t)| t.id)
        .collect()
}

fn by_format(tracks: Vec<&Track>) -> Formats {
    group_by(tracks.into_iter().map(|t| (t.format, t)))
        .into_iter()
        .map(|(f, v)| (f, in_order_without_copies(v)))
        .collect()
}

fn album(units: Vec<Unit<'_>>) -> Album {
    let artist = units[0].artist.clone();
    let title = units[0].title.clone();
    let tracks = units.into_iter().flat_map(|u| u.tracks).collect();
    Album {
        artist,
        title,
        tracks: by_format(tracks),
    }
}

/// One folder, from tracks given as (folder names below it, track).
fn folder(name: String, entries: Vec<(Vec<String>, &Track)>) -> Folder {
    let (here, below): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|(parts, _)| parts.is_empty());
    let mut children: Vec<Folder> = group_by(
        below
            .into_iter()
            .map(|(parts, t)| (parts[0].clone(), (parts[1..].to_vec(), t))),
    )
    .into_iter()
    .map(|(n, v)| folder(n, v))
    .collect();
    children.sort_by_key(|f| (f.name.to_lowercase(), f.name.clone()));
    Folder {
        name,
        children,
        tracks: by_format(here.into_iter().map(|(_, t)| t).collect()),
    }
}

/// Merge a folder that has no tracks and one subfolder into it. "A" over
/// "A" shows once; "A" over "B" shows as "A/B".
fn collapse(f: Folder) -> Folder {
    let children: Vec<Folder> = f.children.into_iter().map(collapse).collect();
    match (f.tracks.is_empty(), <[Folder; 1]>::try_from(children)) {
        (true, Ok([child])) => Folder {
            name: match child.name == f.name {
                true => child.name.clone(),
                false => format!("{}/{}", f.name, child.name),
            },
            ..child
        },
        (_, Ok([child])) => Folder {
            children: vec![child],
            ..f
        },
        (_, Err(children)) => Folder { children, ..f },
    }
}

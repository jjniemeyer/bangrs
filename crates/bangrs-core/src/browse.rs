//! Albums, artists and folders, built from the scanned tracks.
//!
//! Everything here is a pure function over `&[Track]`. Nothing is cached:
//! grouping a 2 000-track library takes a few milliseconds, so callers run
//! it again whenever the library changes.

use crate::library::{AudioFormat, Track, TrackId};
use camino::Utf8Path;
use std::collections::BTreeMap;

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
    todo!("green: {formats:?} {preferred:?}")
}

/// Group tracks into albums, in artist then title order.
pub fn group(tracks: &[Track]) -> Vec<Album> {
    todo!("green: {}", tracks.len())
}

/// Albums per artist, in artist order, each artist's albums in title
/// order. Both orders ignore case and punctuation.
pub fn by_artist(albums: &[Album]) -> Vec<(&Artist, Vec<&Album>)> {
    todo!("green: {}", albums.len())
}

/// Every format in the library, in label order.
pub fn library_formats(tracks: &[Track]) -> Vec<AudioFormat> {
    todo!("green: {}", tracks.len())
}

/// The format with the most tracks. Ties go to the first label.
pub fn default_format(tracks: &[Track]) -> Option<AudioFormat> {
    todo!("green: {}", tracks.len())
}

/// The folder tree under `root`, from each track's folder. A track outside
/// `root` counts as directly in it.
pub fn folder_tree(tracks: &[Track], root: &Utf8Path) -> Folder {
    todo!("green: {} {root}", tracks.len())
}

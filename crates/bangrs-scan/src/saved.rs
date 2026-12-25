//! Libraries kept between runs.

use crate::cover::{Covers, decode_cover, encode_cover, fnv1a};
use crate::plan::Entry;
use crate::scanner::{Scanner, Stamp};
use bangrs_core::{AudioFormat, Cover, ReleaseId, Track};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

/// Raise this whenever `SavedTrack` changes, or the scanner reads a tag
/// differently. Older files are then ignored and the library is scanned
/// again.
const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SavedLibrary {
    format: u32,
    root: String,
    files: Vec<SavedFile>,
}

#[derive(Serialize, Deserialize)]
struct SavedFile {
    path: String,
    stamp: Stamp,
    track: Option<SavedTrack>,
}

#[derive(Serialize, Deserialize)]
struct SavedTrack {
    title: String,
    artist: Option<String>,
    album: Option<String>,
    duration: Duration,
    sample_rate: u32,
    channels: u16,
    disc: Option<u32>,
    track_number: Option<u32>,
    album_artist: Option<String>,
    format: String,
    cover: Option<u64>,
    release: Option<String>,
    /// Missing in libraries saved before 0.4.2. They load without years,
    /// which are then read per album, so `FORMAT` wasn't raised for this.
    year: Option<u16>,
}

/// Where libraries are kept. Without folders it holds nothing.
#[derive(Default)]
pub struct Store {
    /// Libraries and covers.
    pub cache: Option<PathBuf>,
    /// The file that names the last folder opened.
    pub last: Option<PathBuf>,
}

impl Store {
    pub fn last(&self) -> Option<PathBuf> {
        let text = fs::read_to_string(self.last.as_ref()?).ok()?;
        Some(PathBuf::from(text))
    }

    /// A folder whose name isn't UTF-8 is not remembered.
    pub fn remember(&self, root: &Path) -> io::Result<()> {
        self.last
            .as_ref()
            .zip(root.to_str())
            .map_or(Ok(()), |(to, root)| write_whole(to, root.as_bytes()))
    }

    /// The saved library for `root`, with new IDs. `None` if there is
    /// none, or it can't be used for any reason.
    pub fn load(
        &self,
        root: &Path,
        scanner: &dyn Scanner,
        covers: &mut Covers,
    ) -> Option<Vec<Entry>> {
        let data = fs::read(self.library_file(root)?).ok()?;
        let saved: SavedLibrary = serde_json::from_slice(&data).ok()?;
        if saved.format != FORMAT || saved.root != root.to_str()? {
            return None;
        }
        // Each picture is loaded once and shared. One that can't be loaded
        // is left out, because `None` in `Covers` means "never try again".
        let loaded = keys(&saved.files)
            .into_iter()
            .filter_map(|key| Some((key, Some(self.load_cover(key)?))));
        covers.extend(loaded);
        saved
            .files
            .into_iter()
            .map(|f| entry(f, scanner, covers))
            .collect()
    }

    /// Covers are written first, so a library never names a picture that
    /// isn't there yet.
    pub fn save(&self, root: &Path, entries: &[Entry], covers: &Covers) -> io::Result<()> {
        let Some((file, root)) = self.library_file(root).zip(root.to_str()) else {
            return Ok(());
        };
        let files: Vec<SavedFile> = entries
            .iter()
            .map(|e| SavedFile {
                path: e.path.to_string(),
                stamp: e.stamp,
                track: e.track.as_ref().map(|t| saved_track(t, covers)),
            })
            .collect();
        keys(&files)
            .into_iter()
            .try_for_each(|key| self.save_cover(key, covers))?;
        let library = SavedLibrary {
            format: FORMAT,
            root: root.into(),
            files,
        };
        write_whole(&file, &serde_json::to_vec(&library)?)
    }

    fn library_file(&self, root: &Path) -> Option<PathBuf> {
        let name = format!("{:016x}.json", fnv1a(root.to_str()?.as_bytes()));
        Some(self.cache.as_ref()?.join("libraries").join(name))
    }

    fn cover_file(&self, key: u64) -> Option<PathBuf> {
        let name = format!("{key:016x}.png");
        Some(self.cache.as_ref()?.join("embedded").join(name))
    }

    fn load_cover(&self, key: u64) -> Option<Cover> {
        decode_cover(&fs::read(self.cover_file(key)?).ok()?)
    }

    /// The name is the picture's hash, so a file that exists is right.
    fn save_cover(&self, key: u64, covers: &Covers) -> io::Result<()> {
        let to = self.cover_file(key).filter(|p| !p.exists());
        match to.zip(covers.get(&key).cloned().flatten()) {
            Some((to, cover)) => write_whole(&to, &encode_cover(&cover)?),
            None => Ok(()),
        }
    }
}

fn keys(files: &[SavedFile]) -> HashSet<u64> {
    files
        .iter()
        .filter_map(|f| f.track.as_ref()?.cover)
        .collect()
}

/// Every field is named, so adding one to `Track` stops this compiling
/// until someone decides whether to save it. If so, raise `FORMAT`.
fn saved_track(t: &Track, covers: &Covers) -> SavedTrack {
    let Track {
        id: _,
        path: _,
        title,
        artist,
        album,
        duration,
        sample_rate,
        channels,
        // The scanner never sets it.
        replay_gain_db: _,
        disc,
        track_number,
        album_artist,
        format,
        cover,
        release,
        year,
    } = t;
    let key = |c: &Cover| {
        covers
            .iter()
            .find_map(|(k, v)| (v.as_ref() == Some(c)).then_some(*k))
    };
    SavedTrack {
        title: title.clone(),
        artist: artist.clone(),
        album: album.clone(),
        duration: *duration,
        sample_rate: *sample_rate,
        channels: *channels,
        disc: *disc,
        track_number: *track_number,
        album_artist: album_artist.clone(),
        format: format.label().into(),
        cover: cover.as_ref().and_then(key),
        release: release.map(|r| r.to_string()),
        year: *year,
    }
}

/// `None` for a format label this version doesn't know.
fn entry(f: SavedFile, scanner: &dyn Scanner, covers: &Covers) -> Option<Entry> {
    let path = camino::Utf8PathBuf::from(f.path);
    let Some(t) = f.track else {
        return Some(Entry {
            path,
            stamp: f.stamp,
            track: None,
        });
    };
    let cover = t.cover.and_then(|key| covers.get(&key).cloned().flatten());
    // With its picture lost, the file counts as changed.
    let lost = t.cover.is_some() && cover.is_none();
    Some(Entry {
        path: path.clone(),
        stamp: match lost {
            true => Stamp::default(),
            false => f.stamp,
        },
        track: Some(Track {
            id: scanner.next_id(),
            path,
            title: t.title,
            artist: t.artist,
            album: t.album,
            duration: t.duration,
            sample_rate: t.sample_rate,
            channels: t.channels,
            replay_gain_db: None,
            disc: t.disc,
            track_number: t.track_number,
            album_artist: t.album_artist,
            format: AudioFormat::from_label(&t.format)?,
            cover,
            release: t.release.as_deref().and_then(ReleaseId::parse),
            year: t.year,
        }),
    })
}

/// Write beside the target, then rename, so a crash can't leave half a
/// file.
fn write_whole(to: &Path, data: &[u8]) -> io::Result<()> {
    to.parent().map_or(Ok(()), fs::create_dir_all)?;
    let tmp = to.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, to)
}

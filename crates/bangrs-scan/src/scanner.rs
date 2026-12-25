use crate::cover::{Covers, cover_of};
use crate::error::ScanError;
use bangrs_core::{AudioFormat, ReleaseId, Track, TrackId};
use camino::{Utf8Path, Utf8PathBuf};
use lofty::config::ParseOptions;
use lofty::file::AudioFile;
use lofty::file::{FileType, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey, Tag};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

/// A file's size and modified time. The default never matches a real
/// file, so an entry carrying it is read again at the next check.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    /// Nanoseconds since 1970. Earlier dates count as 0.
    pub modified: u64,
}

/// An audio file found by a walk, not opened yet.
#[derive(Debug, Clone)]
pub struct Found {
    /// The path to open. `path` may differ if the name isn't UTF-8.
    pub file: PathBuf,
    pub path: Utf8PathBuf,
    pub stamp: Stamp,
}

/// What a walk found, in name order within each folder.
#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<Found>,
    /// Folders and files that couldn't be looked at.
    pub unreadable: Vec<PathBuf>,
}

pub trait Scanner: Send + Sync {
    /// List the audio files under `root` without opening them.
    fn walk(&self, root: &Path) -> Walk;

    /// Read one file. It keeps the ID in `known`, or gets a new one.
    fn read(
        &self,
        found: &Found,
        known: Option<TrackId>,
        covers: &mut Covers,
    ) -> Result<Track, ScanError>;

    /// An ID no other track from this scanner has.
    fn next_id(&self) -> TrackId;

    /// Walk `root` and read every file.
    fn scan<'a>(&'a self, root: &Path) -> Box<dyn Iterator<Item = Result<Track, ScanError>> + 'a> {
        let mut covers = Covers::new();
        let files = self.walk(root).files.into_iter();
        Box::new(files.map(move |f| self.read(&f, None, &mut covers)))
    }
}

/// Scans a directory tree for audio files.
///
/// TrackIds are allocated from a counter owned by this scanner instance:
/// they are unique and monotonically increasing across *all* `scan` calls
/// on the same instance (including concurrent ones — allocation is atomic).
/// A new `FilesystemScanner` starts a fresh ID namespace at 0.
pub struct FilesystemScanner {
    counter: AtomicU64,
}

impl Default for FilesystemScanner {
    fn default() -> Self {
        Self {
            counter: AtomicU64::new(0),
        }
    }
}

impl FilesystemScanner {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Read a file's tags and properties, with the type taken from its first
/// bytes. `lofty::read_from_path` trusts the extension, so it reads an Opus
/// file named `.ogg` as Vorbis and fails.
fn read_tagged(path: &Path) -> lofty::error::Result<TaggedFile> {
    Probe::open(path)?.guess_file_type()?.read()
}

fn probe(
    found: &Found,
    known: Option<TrackId>,
    counter: &AtomicU64,
    covers: &mut Covers,
) -> Result<Track, ScanError> {
    let utf8_path = found.path.clone();
    let tagged = read_tagged(&found.file).map_err(|source| ScanError::TagRead {
        path: utf8_path.clone(),
        source,
    })?;
    let props = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let title = tag
        .and_then(|t| t.title().map(|c| c.to_string()))
        .unwrap_or_else(|| utf8_path.file_stem().unwrap_or("").to_string());
    let artist = tag.and_then(|t| t.artist().map(|c| c.to_string()));
    let album = tag.and_then(|t| t.album().map(|c| c.to_string()));
    let id = known.unwrap_or_else(|| TrackId(counter.fetch_add(1, Ordering::Relaxed)));
    Ok(Track {
        id,
        path: utf8_path,
        title,
        artist,
        album,
        duration: props.duration(),
        sample_rate: props.sample_rate().unwrap_or(0),
        channels: props.channels().map(u16::from).unwrap_or(0),
        replay_gain_db: None,
        disc: tag.and_then(|t| t.disk()),
        track_number: tag.and_then(|t| t.track()),
        album_artist: tag
            .and_then(|t| t.get_string(ItemKey::AlbumArtist))
            .map(str::to_string),
        format: format_of(tagged.file_type()),
        cover: tag.and_then(|t| cover_of(t, covers)),
        release: tag
            .and_then(|t| t.get_string(ItemKey::MusicBrainzReleaseId))
            .and_then(ReleaseId::parse),
        year: tag.and_then(year_of),
    })
}

/// The year an album first came out, else the year of this release.
/// Dates look like "1964" or "1964-01-13".
fn year_of(tag: &Tag) -> Option<u16> {
    [
        ItemKey::OriginalReleaseDate,
        ItemKey::RecordingDate,
        ItemKey::Year,
    ]
    .into_iter()
    .filter_map(|key| tag.get_string(key))
    .filter_map(|date| date.trim().get(..4)?.parse().ok())
    .find(|year| *year > 0)
}

/// Only the year of one file. `None` if it has none or can't be read.
/// The length and the cover are skipped, so an OGG isn't read to its end.
pub fn read_year(path: &Utf8Path) -> Option<u16> {
    let tags_only = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let tagged = Probe::open(path)
        .ok()?
        .options(tags_only)
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .and_then(year_of)
}

/// The format of a file as lofty detected it from its content. An `.ogg`
/// can hold Vorbis or Opus, so the extension can't tell.
pub fn format_of(file_type: FileType) -> AudioFormat {
    match file_type {
        FileType::Mpeg => AudioFormat::MP3,
        FileType::Vorbis => AudioFormat::VORBIS,
        FileType::Opus => AudioFormat::OPUS,
        FileType::Flac => AudioFormat::FLAC,
        FileType::Wav => AudioFormat::WAV,
        _ => AudioFormat::OTHER,
    }
}

/// macOS metadata: AppleDouble `._*` files and `__MACOSX` folders. They
/// carry an audio extension but no audio, so they are never opened.
fn is_junk(e: &walkdir::DirEntry) -> bool {
    let name = e.file_name().to_string_lossy();
    name.starts_with("._") || (e.file_type().is_dir() && name == "__MACOSX")
}

impl Scanner for FilesystemScanner {
    fn walk(&self, root: &Path) -> Walk {
        walkdir::WalkDir::new(root)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_junk(e))
            .map(|entry| entry.and_then(|e| found(&e)))
            .fold(Walk::default(), |mut walk, item| {
                match item {
                    Ok(file) => walk.files.extend(file),
                    // An error without a path could be anywhere.
                    Err(e) => walk.unreadable.push(e.path().unwrap_or(root).to_path_buf()),
                }
                walk
            })
    }

    fn read(
        &self,
        found: &Found,
        known: Option<TrackId>,
        covers: &mut Covers,
    ) -> Result<Track, ScanError> {
        probe(found, known, &self.counter, covers)
    }

    fn next_id(&self) -> TrackId {
        TrackId(self.counter.fetch_add(1, Ordering::Relaxed))
    }
}

/// The entry as a `Found`, or `None` if it isn't an audio file.
fn found(e: &walkdir::DirEntry) -> Result<Option<Found>, walkdir::Error> {
    match e.file_type().is_file() && has_audio_extension(e.path()) {
        false => Ok(None),
        true => Ok(Some(Found {
            file: e.path().to_path_buf(),
            path: Utf8PathBuf::from(e.path().to_string_lossy().into_owned()),
            stamp: stamp_of(&e.metadata()?),
        })),
    }
}

fn has_audio_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "mp3" | "flac" | "wav" | "ogg")
}

fn stamp_of(m: &std::fs::Metadata) -> Stamp {
    let modified = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    Stamp {
        size: m.len(),
        modified: modified.as_nanos() as u64,
    }
}

pub struct FakeScanner {
    pub items: Vec<Result<Track, ScanError>>,
}

/// IDs for tracks a `FakeScanner` didn't come with, far above any a test
/// picks.
static NEXT_FAKE: AtomicU64 = AtomicU64::new(1_000_000);

impl Scanner for FakeScanner {
    /// One file per item. `file` holds the item's position, because a
    /// failed item has no path and tests may repeat one.
    fn walk(&self, _root: &Path) -> Walk {
        let files = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| Found {
                file: PathBuf::from(i.to_string()),
                path: match item {
                    Ok(track) => track.path.clone(),
                    Err(_) => Utf8PathBuf::from(format!("/failed/{i}")),
                },
                // Not the default, which always counts as changed.
                stamp: Stamp {
                    size: 1,
                    modified: 1,
                },
            })
            .collect();
        Walk {
            files,
            ..Walk::default()
        }
    }

    fn read(
        &self,
        found: &Found,
        known: Option<TrackId>,
        _covers: &mut Covers,
    ) -> Result<Track, ScanError> {
        let position = found.file.to_str().and_then(|s| s.parse().ok());
        match position.and_then(|i: usize| self.items.get(i)) {
            Some(Ok(track)) => Ok(Track {
                id: known.unwrap_or(track.id),
                ..track.clone()
            }),
            Some(Err(e)) => Err(ScanError::UnsupportedFormat(e.to_string())),
            None => Err(ScanError::UnsupportedFormat("no such item".into())),
        }
    }

    fn next_id(&self) -> TrackId {
        TrackId(NEXT_FAKE.fetch_add(1, Ordering::Relaxed))
    }
}

use crate::cover::{Covers, cover_of};
use crate::error::ScanError;
use bangrs_core::{AudioFormat, ReleaseId, Track, TrackId};
use camino::Utf8PathBuf;
use lofty::file::AudioFile;
use lofty::file::{FileType, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub trait Scanner: Send + Sync {
    fn scan<'a>(&'a self, root: &Path) -> Box<dyn Iterator<Item = Result<Track, ScanError>> + 'a>;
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

fn probe(path: &Path, counter: &AtomicU64, covers: &mut Covers) -> Result<Track, ScanError> {
    let utf8_path = Utf8PathBuf::from_path_buf(path.to_path_buf())
        .unwrap_or_else(|p| Utf8PathBuf::from(p.to_string_lossy().into_owned()));
    let tagged = read_tagged(path).map_err(|source| ScanError::TagRead {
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
    let id = TrackId(counter.fetch_add(1, Ordering::Relaxed));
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
    })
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
    fn scan<'a>(&'a self, root: &Path) -> Box<dyn Iterator<Item = Result<Track, ScanError>> + 'a> {
        let counter = &self.counter;
        let mut covers = Covers::new();
        let iter = walkdir::WalkDir::new(root)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_junk(e))
            .filter_map(|entry_res| match entry_res {
                Ok(e) if e.file_type().is_file() => Some(e),
                _ => None,
            })
            .filter(|e| {
                let ext = e
                    .path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                matches!(ext.as_str(), "mp3" | "flac" | "wav" | "ogg")
            })
            .map(move |entry| probe(entry.path(), counter, &mut covers));
        Box::new(iter)
    }
}

pub struct FakeScanner {
    pub items: Vec<Result<Track, ScanError>>,
}

impl Scanner for FakeScanner {
    fn scan<'a>(&'a self, _root: &Path) -> Box<dyn Iterator<Item = Result<Track, ScanError>> + 'a> {
        let iter = self.items.iter().map(|r| match r {
            Ok(t) => Ok(t.clone()),
            Err(e) => Err(ScanError::UnsupportedFormat(e.to_string())),
        });
        Box::new(iter)
    }
}

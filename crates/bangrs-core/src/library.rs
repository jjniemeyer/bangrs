use crate::cover::Cover;
use crate::release::ReleaseId;
use camino::{Utf8Path, Utf8PathBuf};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TrackId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlbumId(pub u64);

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: TrackId,
    pub path: Utf8PathBuf,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Duration,
    pub sample_rate: u32,
    pub channels: u16,
    pub replay_gain_db: Option<f32>,
    pub disc: Option<u32>,
    pub track_number: Option<u32>,
    pub album_artist: Option<String>,
    pub format: AudioFormat,
    /// The picture embedded in the file, shared with the other tracks that
    /// carry the same one.
    pub cover: Option<Cover>,
    /// The MusicBrainz release in the file's tag, for finding a cover.
    pub release: Option<ReleaseId>,
    /// The year the album first came out, else the year of this release.
    /// `None` also means "not read yet", in a library saved before 0.4.2.
    pub year: Option<u16>,
}

/// How a file's audio is coded, read from the file's content rather than
/// its extension. It wraps the label shown in the format box, and orders
/// by that label, so ties between formats break the same way everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AudioFormat(&'static str);

impl AudioFormat {
    pub const MP3: Self = Self("MP3");
    pub const VORBIS: Self = Self("Vorbis");
    pub const OPUS: Self = Self("Opus");
    pub const FLAC: Self = Self("FLAC");
    pub const WAV: Self = Self("WAV");
    /// Anything else the scanner reads, such as Speex in an `.ogg`.
    pub const OTHER: Self = Self("Other");

    /// The text shown in the format box.
    pub fn label(self) -> &'static str {
        self.0
    }
}

impl AudioFormat {
    /// The format with this label.
    pub fn from_label(label: &str) -> Option<Self> {
        [
            Self::MP3,
            Self::VORBIS,
            Self::OPUS,
            Self::FLAC,
            Self::WAV,
            Self::OTHER,
        ]
        .into_iter()
        .find(|f| f.label() == label)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackRow {
    pub id: TrackId,
    /// The number in the file's tag.
    pub number: Option<u32>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
}

impl From<&Track> for TrackRow {
    fn from(t: &Track) -> Self {
        TrackRow {
            id: t.id,
            number: t.track_number,
            title: t.title.clone(),
            artist: t.artist.clone().unwrap_or_default(),
            album: t.album.clone().unwrap_or_default(),
            duration_ms: t.duration.as_millis() as u64,
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Library {
    tracks: Vec<Track>,
    by_id: HashMap<TrackId, usize>,
}

impl Library {
    pub fn new(tracks: Vec<Track>) -> Self {
        let by_id = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        Self { tracks, by_id }
    }
    pub fn get(&self, id: TrackId) -> Option<&Track> {
        self.by_id.get(&id).map(|&i| &self.tracks[i])
    }
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Track> {
        self.tracks.iter()
    }
    pub fn len(&self) -> usize {
        self.tracks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Folder, then disc (missing counts as 1), then track number (missing
/// sorts last).
fn sort_key(t: &Track) -> (Option<&Utf8Path>, u32, u32) {
    (
        t.path.parent(),
        t.disc.unwrap_or(1),
        t.track_number.unwrap_or(u32::MAX),
    )
}

/// Sorts tracks by folder, disc and track number. The sort is stable, so
/// ties keep their input order, which is the scanner's walk order.
pub fn sort_tracks(tracks: &mut [Track]) {
    tracks.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track(id: u64, title: &str) -> Track {
        Track {
            id: TrackId(id),
            path: format!("/tmp/{id}.wav").into(),
            title: title.into(),
            artist: Some("TestArtist".into()),
            album: Some("TestAlbum".into()),
            duration: Duration::from_secs(1),
            sample_rate: 44100,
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

    #[test]
    fn new_library_indexes_tracks_by_id() {
        let lib = Library::new(vec![sample_track(1, "a"), sample_track(2, "b")]);
        assert_eq!(lib.len(), 2);
        assert_eq!(lib.get(TrackId(1)).map(|t| t.title.as_str()), Some("a"));
        assert_eq!(lib.get(TrackId(2)).map(|t| t.title.as_str()), Some("b"));
    }

    #[test]
    fn get_returns_none_for_unknown_id() {
        let lib = Library::new(vec![sample_track(1, "a")]);
        assert_eq!(lib.get(TrackId(9999)), None);
    }

    #[test]
    fn empty_library_is_empty() {
        let lib = Library::new(vec![]);
        assert!(lib.is_empty());
        assert_eq!(lib.len(), 0);
    }

    fn numbered(id: u64, dir: &str, disc: Option<u32>, n: Option<u32>) -> Track {
        Track {
            path: format!("{dir}/{id}.ogg").into(),
            disc,
            track_number: n,
            ..sample_track(id, "t")
        }
    }

    fn ids(tracks: &[Track]) -> Vec<u64> {
        tracks.iter().map(|t| t.id.0).collect()
    }

    #[test]
    fn sort_groups_by_folder() {
        let mut t = vec![
            numbered(1, "/x/B", None, Some(1)),
            numbered(2, "/x/A", None, Some(1)),
            numbered(3, "/x/B", None, Some(2)),
            numbered(4, "/x/A", None, Some(2)),
        ];
        sort_tracks(&mut t);
        assert_eq!(ids(&t), vec![2, 4, 1, 3]);
    }

    #[test]
    fn sort_orders_disc_then_track() {
        let mut t = vec![
            numbered(1, "/x", Some(2), Some(1)),
            numbered(2, "/x", Some(1), Some(2)),
            numbered(3, "/x", Some(1), Some(1)),
        ];
        sort_tracks(&mut t);
        assert_eq!(ids(&t), vec![3, 2, 1]);
    }

    #[test]
    fn missing_disc_counts_as_disc_one() {
        let mut t = vec![
            numbered(1, "/x", Some(2), Some(1)),
            numbered(2, "/x", None, Some(5)),
        ];
        sort_tracks(&mut t);
        assert_eq!(ids(&t), vec![2, 1]);
    }

    #[test]
    fn missing_track_number_sorts_last() {
        let mut t = vec![
            numbered(1, "/x", Some(1), None),
            numbered(2, "/x", Some(1), Some(99)),
        ];
        sort_tracks(&mut t);
        assert_eq!(ids(&t), vec![2, 1]);
    }

    #[test]
    fn sort_is_stable_for_ties() {
        let mut t = vec![
            numbered(3, "/x", None, None),
            numbered(1, "/x", None, None),
            numbered(2, "/x", None, None),
        ];
        sort_tracks(&mut t);
        assert_eq!(ids(&t), vec![3, 1, 2]);
    }
}

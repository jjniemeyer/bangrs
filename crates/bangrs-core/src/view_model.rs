use crate::browse::{Formats, Heading, choose, heading};
use crate::cover::Cover;
use crate::event::Event;
use crate::library::{Library, Track, TrackId, TrackRow};
use crate::nav::{Catalog, Nav, Step};
use crate::play_order::{ListTally, Tally, played_before, upcoming_after};
use crate::release::ReleaseId;
use camino::{Utf8Path, Utf8PathBuf};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewModel {
    pub is_playing: bool,
    pub is_paused: bool,
    pub current_track: Option<TrackId>,
    pub position_ms: u64,
    /// The rows of the track list: what the browser shows, not the whole
    /// library.
    pub tracks: Vec<TrackRow>,
    /// `None` = no error. Cleared by PlaybackStarted / PlaybackResumed / TrackEnded
    /// and by `set_library`; set by TrackFailed / FatalError / Starved (latest
    /// reason wins).
    pub error_banner: Option<String>,
    /// Scan progress or the last scan's summary, shown under the buttons.
    /// `None` shows nothing.
    pub status: Option<String>,
    /// Both browse trees for the loaded library.
    pub catalog: Arc<Catalog>,
    /// Where the browser is, and the selected track.
    pub nav: Nav,
    /// The play list the UI last sent, followed through the events.
    /// `None` when no list is playing.
    pub list: Option<ListTally>,
    /// The album or folder the last list came from, in every format, so a
    /// format switch can find what follows.
    pub playing_from: Formats,
    /// The cover of the album or folder the last list came from.
    pub list_cover: Option<Cover>,
    /// The release whose cover the last list lacked when it started.
    pub list_release: Option<ReleaseId>,
    /// Downloaded covers. Shared, because the timer clones the view model.
    pub fetched: Arc<HashMap<ReleaseId, Cover>>,
    /// The loaded library.
    pub library: Arc<Library>,
    /// The loaded library's folder. `None` until one is open.
    pub root: Option<Utf8PathBuf>,
    /// The playing track, for the player bar.
    pub now: Option<NowPlaying>,
    /// The library the last list was started from.
    pub list_library: Arc<Library>,
    /// Years read after the scan. A track in here has been read, even if
    /// it had no year. Shared, because the timer clones the view model.
    pub years: Arc<HashMap<TrackId, Option<u16>>>,
}

/// The playing track, as the player bar shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub id: TrackId,
    pub title: String,
    /// "Artist — Album", or whichever is known.
    pub subtitle: String,
    pub duration_ms: u64,
}

impl From<&Track> for NowPlaying {
    fn from(t: &Track) -> Self {
        let parts: Vec<&str> = [&t.artist, &t.album]
            .into_iter()
            .filter_map(|p| p.as_deref())
            .collect();
        Self {
            id: t.id,
            title: t.title.clone(),
            subtitle: parts.join(" — "),
            duration_ms: t.duration.as_millis() as u64,
        }
    }
}

impl ViewModel {
    pub fn apply(mut self, ev: &Event) -> Self {
        match ev {
            Event::PlaybackStarted { track_id } => {
                self.is_playing = true;
                self.is_paused = false;
                self.current_track = Some(*track_id);
                self.now = self.now_from(*track_id);
                self.error_banner = None;
                // The highlight follows playback. A list from a replaced
                // library has no row to move it to.
                self.nav.selected = self
                    .library
                    .get(*track_id)
                    .map(|t| t.id)
                    .or(self.nav.selected);
            }
            Event::PlaybackPaused => {
                self.is_playing = false;
                self.is_paused = true;
            }
            Event::PlaybackResumed => {
                self.is_playing = true;
                self.is_paused = false;
                self.error_banner = None;
            }
            Event::PlaybackStopped => {
                self.is_playing = false;
                self.is_paused = false;
                self.current_track = None;
            }
            Event::TrackEnded { .. } => {
                self.is_playing = false;
                self.current_track = None;
                self.error_banner = None;
            }
            Event::TrackFailed { reason, .. } => {
                self.error_banner = Some(reason.clone());
            }
            // The engine gave up and stopped; it is still running.
            Event::FatalError(reason) => {
                self.is_playing = false;
                self.is_paused = false;
                self.current_track = None;
                self.error_banner = Some(reason.clone());
            }
            // Still playing: only the banner changes.
            Event::Starved { recent } => {
                self.error_banner = Some(format!("Playback is stuttering ({recent} dropouts)"));
            }
            Event::PositionUpdate { ms } => {
                self.position_ms = *ms;
            }
        }
        match self.list.take().map(|t| t.apply(ev)) {
            Some(Tally::Going(t)) => self.list = Some(t),
            Some(Tally::Over(Some(banner))) => self.error_banner = Some(banner),
            _ => {}
        }
        self.keep_now()
    }
    /// The UI sent `Command::PlayList { tracks, start }` with the shown
    /// tracks.
    pub fn start_list(self, tracks: &[TrackId], start: usize) -> Self {
        Self {
            list_cover: self.shown_cover(),
            list_release: self.wanted_cover(),
            list_library: self.library.clone(),
            list: ListTally::new(tracks, start),
            playing_from: self.nav.source(&self.catalog).cloned().unwrap_or_default(),
            ..self
        }
    }
    /// The cover above the track list. Any embedded cover comes before
    /// any downloaded one, and within each the listed tracks come before
    /// the same album's other formats.
    pub fn shown_cover(&self) -> Option<Cover> {
        self.first_shown(|t| t.cover.clone())
            .or_else(|| self.first_shown(|t| self.fetched.get(&t.release?).cloned()))
    }
    /// The first value `pick` finds among the listed tracks, then among
    /// the same album's other formats.
    fn first_shown<T>(&self, pick: impl Fn(&Track) -> Option<T>) -> Option<T> {
        let listed = self.tracks.iter().map(|r| r.id);
        let every_format = self.nav.source(&self.catalog).into_iter();
        listed
            .chain(every_format.flat_map(|f| f.values().flatten().copied()))
            .find_map(|id| pick(self.library.get(id)?))
    }
    /// The release to ask for: the first among the shown tracks, when
    /// they have no cover at all.
    pub fn wanted_cover(&self) -> Option<ReleaseId> {
        match self.shown_cover() {
            Some(_) => None,
            None => self.first_shown(|t| t.release),
        }
    }
    /// A downloaded cover. If the playing list lacked it, it becomes the
    /// list's cover.
    pub fn add_cover(self, release: ReleaseId, cover: Cover) -> Self {
        match self.fetched.contains_key(&release) {
            true => self,
            false => {
                let late = (self.list_release == Some(release)).then(|| cover.clone());
                let mut fetched = self.fetched;
                Arc::make_mut(&mut fetched).insert(release, cover);
                Self {
                    list_cover: self.list_cover.or(late),
                    fetched,
                    ..self
                }
            }
        }
    }
    /// The cover beside the buttons: the playing track's own, else the
    /// one of the list it was started from. Between two tracks of a list
    /// no track is current, and the list's cover stays.
    pub fn playing_cover(&self) -> Option<Cover> {
        match (self.current_track, &self.list) {
            (None, None) => None,
            (current, _) => current
                .and_then(|id| self.cover_of(id))
                .or_else(|| self.list_cover.clone()),
        }
    }
    fn cover_of(&self, id: TrackId) -> Option<Cover> {
        self.library.get(id)?.cover.clone()
    }
    /// A list is going and its next track hasn't started yet.
    fn between_tracks(&self) -> bool {
        !self.is_paused && self.current_track.is_none() && self.list.is_some()
    }

    /// Whether the combined button reads Pause: something is playing,
    /// whatever row is selected.
    pub fn shows_pause(&self) -> bool {
        self.is_playing || self.between_tracks()
    }

    /// Whether Previous and Skip are enabled.
    pub fn can_skip(&self) -> bool {
        self.is_playing || self.is_paused || self.between_tracks()
    }

    /// Whether Play on the selected row resumes instead of starting it:
    /// playback is paused, and the row is the playing track.
    pub fn play_resumes(&self) -> bool {
        self.is_paused && self.nav.selected.is_some() && self.nav.selected == self.current_track
    }

    /// The preferred format's tracks on each side of the playing one.
    /// `None` when nothing plays, or the playing track isn't in the loaded
    /// library.
    pub fn around(&self) -> Option<(Vec<TrackId>, Vec<TrackId>)> {
        let current = self.library.get(self.current_track?)?;
        let (_, ids) = choose(&self.playing_from, self.nav.format)?;
        let album = || ids.iter().filter_map(|&id| self.library.get(id));
        Some((
            played_before(album(), current),
            upcoming_after(album(), current),
        ))
    }
    /// The UI sent `Command::SetList` whose `after` is `upcoming`.
    pub fn set_upcoming(mut self, upcoming: &[TrackId]) -> Self {
        self.list_library = self.library.clone();
        self.list = match (self.list.take(), self.current_track) {
            (Some(t), Some(current)) => Some(t.set_upcoming(upcoming, current)),
            (list, _) => list,
        };
        self
    }
    /// A new library under `root`: the browser starts again at the root of
    /// the current view, in the library's most common format, with nothing
    /// selected.
    pub fn set_library(self, lib: Arc<Library>, root: &Utf8Path) -> Self {
        let catalog = Arc::new(Catalog::new(lib.tracks(), root));
        let nav = Nav {
            mode: self.nav.mode,
            ..Nav::start(&catalog)
        };
        ViewModel {
            tracks: catalog.rows_of(&nav.shown(&catalog)),
            error_banner: None,
            root: Some(root.to_path_buf()),
            catalog,
            nav,
            library: lib,
            ..self
        }
    }

    /// Apply one browser step and refresh the track list.
    pub fn navigate(self, step: Step) -> Self {
        let nav = self.nav.step(&self.catalog, step);
        ViewModel {
            tracks: self.catalog.rows_of(&nav.shown(&self.catalog)),
            nav,
            ..self
        }
    }

    /// The selected track's row in the track list, or -1 when nothing is
    /// selected or the selected track isn't listed.
    pub fn selected_row(&self) -> i32 {
        self.nav
            .selected
            .and_then(|id| self.tracks.iter().position(|r| r.id == id))
            .map_or(-1, |i| i as i32)
    }
}

impl ViewModel {
    fn now_from(&self, id: TrackId) -> Option<NowPlaying> {
        self.list_library
            .get(id)
            .or_else(|| self.library.get(id))
            .map(NowPlaying::from)
    }

    /// Between two tracks the list is still going, so the text stays.
    fn keep_now(mut self) -> Self {
        let going = self.current_track.is_some() || self.list.is_some();
        self.now = self.now.take().filter(|_| going);
        self
    }

    /// The playing track's row in the track list, or -1.
    pub fn playing_row(&self) -> i32 {
        self.now
            .as_ref()
            .and_then(|n| self.tracks.iter().position(|r| r.id == n.id))
            .map_or(-1, |i| i as i32)
    }

    /// The heading for the listed tracks.
    pub fn heading(&self) -> Option<Heading> {
        let listed: Vec<&Track> = self
            .tracks
            .iter()
            .filter_map(|r| self.library.get(r.id))
            .collect();
        heading(&listed, &self.years)
    }

    /// The listed tracks whose year nobody has looked for yet.
    pub fn wanted_years(&self) -> Vec<(TrackId, Utf8PathBuf)> {
        self.tracks
            .iter()
            .filter_map(|r| self.library.get(r.id))
            .filter(|t| t.year.is_none() && !self.years.contains_key(&t.id))
            .map(|t| (t.id, t.path.clone()))
            .collect()
    }

    pub fn add_years(self, found: HashMap<TrackId, Option<u16>>) -> Self {
        let mut years = self.years;
        Arc::make_mut(&mut years).extend(found);
        Self { years, ..self }
    }
}

/// The status line after a scan: `"1998 tracks"` or
/// `"1998 tracks, 11 files skipped"`.
pub fn scan_summary(loaded: usize, skipped: usize) -> String {
    match skipped {
        0 => format!("{loaded} tracks"),
        n => format!("{loaded} tracks, {n} files skipped"),
    }
}

/// What an update did to the library.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Change {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

impl Change {
    /// The effect of reading one file. Covers aren't compared: a picture
    /// read again is a new `Cover`, even if it looks the same. Years aren't
    /// either, or a rescan would report every file that gains one.
    pub fn of(old: Option<&Track>, new: Option<&Track>) -> Self {
        let bare = |t: &Track| Track {
            cover: None,
            year: None,
            ..t.clone()
        };
        match (old, new) {
            (None, Some(_)) => Self {
                added: 1,
                ..Self::default()
            },
            (Some(a), Some(b)) if bare(a) != bare(b) => Self {
                updated: 1,
                ..Self::default()
            },
            _ => Self::default(),
        }
    }
}

impl std::ops::Add for Change {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            added: self.added + other.added,
            updated: self.updated + other.updated,
            removed: self.removed + other.removed,
        }
    }
}

/// The status line after an update, such as
/// `"2003 tracks (6 new, 1 removed)"`.
pub fn update_summary(loaded: usize, skipped: usize, c: Change) -> String {
    let parts: Vec<String> = [
        (c.added, "new"),
        (c.updated, "changed"),
        (c.removed, "removed"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    let summary = scan_summary(loaded, skipped);
    match parts.is_empty() {
        true => summary,
        false => format!("{summary} ({})", parts.join(", ")),
    }
}

impl ViewModel {
    /// The same library after a check or a rescan. The browser stays where
    /// it is, and playback and the banner are left alone.
    pub fn update_library(self, lib: Arc<Library>, root: &Utf8Path) -> Self {
        let catalog = Arc::new(Catalog::new(lib.tracks(), root));
        let nav = self.nav.clone().moved(&self.catalog, &catalog);
        ViewModel {
            tracks: catalog.rows_of(&nav.shown(&catalog)),
            root: Some(root.to_path_buf()),
            catalog,
            nav,
            library: lib,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Track, TrackId};
    use std::time::Duration;

    fn sample_track(id: u64) -> Track {
        Track {
            id: TrackId(id),
            path: Utf8PathBuf::from(format!("/tmp/{id}.wav")),
            title: format!("t{id}"),
            artist: None,
            album: None,
            duration: Duration::from_secs(1),
            sample_rate: 44100,
            channels: 2,
            replay_gain_db: None,
            disc: None,
            track_number: None,
            album_artist: None,
            format: crate::library::AudioFormat::MP3,
            cover: None,
            release: None,
            year: None,
        }
    }

    #[test]
    fn default_is_empty() {
        let vm = ViewModel::default();
        assert!(!vm.is_playing && !vm.is_paused);
        assert!(vm.current_track.is_none());
        assert_eq!(vm.position_ms, 0);
        assert!(vm.tracks.is_empty());
    }

    #[test]
    fn playback_started_sets_is_playing() {
        let vm = ViewModel::default().apply(&Event::PlaybackStarted {
            track_id: TrackId(7),
        });
        assert!(vm.is_playing);
        assert!(!vm.is_paused);
        assert_eq!(vm.current_track, Some(TrackId(7)));
    }

    #[test]
    fn playback_paused_clears_is_playing() {
        let vm = ViewModel {
            is_playing: true,
            is_paused: false,
            ..Default::default()
        }
        .apply(&Event::PlaybackPaused);
        assert!(!vm.is_playing);
        assert!(vm.is_paused);
    }

    #[test]
    fn playback_stopped_clears_current_track() {
        let vm = ViewModel {
            is_playing: true,
            current_track: Some(TrackId(3)),
            ..Default::default()
        }
        .apply(&Event::PlaybackStopped);
        assert!(!vm.is_playing);
        assert!(vm.current_track.is_none());
    }

    #[test]
    fn fatal_error_stops_playback_and_shows_its_reason() {
        // The engine stays up after a `FatalError` (it gave up reopening a
        // dead output), but nothing is playing any more.
        let vm = ViewModel {
            is_playing: true,
            is_paused: false,
            current_track: Some(TrackId(3)),
            ..Default::default()
        }
        .apply(&Event::FatalError("audio device lost".into()));
        assert!(!vm.is_playing);
        assert!(!vm.is_paused);
        assert!(vm.current_track.is_none());
        assert_eq!(vm.error_banner, Some("audio device lost".into()));
    }

    #[test]
    fn starved_shows_a_banner_and_playback_goes_on() {
        let vm = ViewModel {
            is_playing: true,
            current_track: Some(TrackId(3)),
            ..Default::default()
        }
        .apply(&Event::Starved { recent: 12 });
        assert!(vm.is_playing);
        assert_eq!(vm.current_track, Some(TrackId(3)));
        assert_eq!(
            vm.error_banner.as_deref(),
            Some("Playback is stuttering (12 dropouts)")
        );
    }

    #[test]
    fn the_next_track_clears_the_starved_banner() {
        let vm = ViewModel::default()
            .apply(&Event::Starved { recent: 12 })
            .apply(&Event::PlaybackStarted {
                track_id: TrackId(4),
            });
        assert_eq!(vm.error_banner, None);
    }

    #[test]
    fn track_failed_sets_error_banner() {
        let vm = ViewModel::default().apply(&Event::TrackFailed {
            track_id: TrackId(1),
            reason: "decode error".into(),
        });
        assert_eq!(vm.error_banner.as_deref(), Some("decode error"));
    }

    #[test]
    fn position_update_sets_position_ms() {
        let vm = ViewModel::default().apply(&Event::PositionUpdate { ms: 12_345 });
        assert_eq!(vm.position_ms, 12_345);
    }

    #[test]
    fn set_library_populates_tracks() {
        let lib = Arc::new(Library::new(vec![
            sample_track(1),
            sample_track(2),
            sample_track(3),
        ]));
        let vm = ViewModel::default().set_library(lib, Utf8Path::new("/tmp"));
        assert_eq!(vm.tracks.len(), 3);
    }

    fn banner_vm() -> ViewModel {
        ViewModel {
            error_banner: Some("prev".into()),
            ..Default::default()
        }
    }

    #[test]
    fn playback_started_clears_banner() {
        let vm = banner_vm().apply(&Event::PlaybackStarted {
            track_id: TrackId(1),
        });
        assert_eq!(vm.error_banner, None);
    }

    #[test]
    fn playback_resumed_clears_banner() {
        let vm = banner_vm().apply(&Event::PlaybackResumed);
        assert_eq!(vm.error_banner, None);
    }

    #[test]
    fn track_ended_clears_banner() {
        let vm = banner_vm().apply(&Event::TrackEnded {
            track_id: TrackId(1),
        });
        assert_eq!(vm.error_banner, None);
    }

    #[test]
    fn playback_paused_does_not_clear_banner() {
        let vm = banner_vm().apply(&Event::PlaybackPaused);
        assert_eq!(vm.error_banner, Some("prev".into()));
    }

    #[test]
    fn playback_stopped_does_not_clear_banner() {
        let vm = banner_vm().apply(&Event::PlaybackStopped);
        assert_eq!(vm.error_banner, Some("prev".into()));
    }

    #[test]
    fn position_update_does_not_clear_banner() {
        // Regression guard for the 200 ms position cadence — a clear here would
        // erase any banner almost immediately.
        let vm = banner_vm().apply(&Event::PositionUpdate { ms: 5000 });
        assert_eq!(vm.error_banner, Some("prev".into()));
    }

    #[test]
    fn track_failed_replaces_banner() {
        let vm = banner_vm().apply(&Event::TrackFailed {
            track_id: TrackId(1),
            reason: "new".into(),
        });
        assert_eq!(vm.error_banner, Some("new".into()));
    }

    #[test]
    fn set_library_clears_banner() {
        let vm = banner_vm().set_library(
            Arc::new(Library::new(vec![sample_track(1)])),
            Utf8Path::new("/tmp"),
        );
        assert_eq!(vm.error_banner, None);
        assert_eq!(vm.tracks.len(), 1);
    }

    #[test]
    fn scan_summary_without_skips() {
        assert_eq!(scan_summary(3, 0), "3 tracks");
    }

    #[test]
    fn scan_summary_with_skips() {
        assert_eq!(scan_summary(3, 2), "3 tracks, 2 files skipped");
    }

    fn failed(id: u64, reason: &str) -> Event {
        Event::TrackFailed {
            track_id: TrackId(id),
            reason: reason.into(),
        }
    }

    #[test]
    fn every_track_of_a_list_failing_sets_the_all_failed_banner() {
        let ids = [TrackId(1), TrackId(2)];
        let vm = ViewModel::default()
            .start_list(&ids, 0)
            .apply(&failed(1, "a"))
            .apply(&failed(2, "gone"));
        assert_eq!(
            vm.error_banner.as_deref(),
            Some("All 2 tracks failed. Last: gone")
        );
        assert_eq!(vm.list, None);
    }

    #[test]
    fn failure_without_a_list_keeps_the_plain_banner() {
        let vm = ViewModel::default()
            .apply(&failed(1, "a"))
            .apply(&failed(2, "gone"));
        assert_eq!(vm.error_banner.as_deref(), Some("gone"));
    }

    #[test]
    fn set_upcoming_ends_the_list_after_the_current_track() {
        let ids = [TrackId(1), TrackId(2)];
        let vm = ViewModel::default()
            .start_list(&ids, 0)
            .apply(&Event::PlaybackStarted {
                track_id: TrackId(1),
            })
            .set_upcoming(&[]);
        assert!(vm.list.is_some(), "the list is still going");
        let vm = vm.apply(&Event::TrackEnded {
            track_id: TrackId(1),
        });
        assert_eq!(vm.list, None);
    }

    // ----- covers -----

    use crate::library::AudioFormat;
    use crate::nav::Step;

    fn cover(edge: u32) -> Cover {
        Cover::new(edge, 1, vec![0; edge as usize * 4])
    }

    fn at(id: u64, dir: &str, cover: Option<&Cover>) -> Track {
        Track {
            path: format!("/m/{dir}/{id}.x").into(),
            album: Some(dir.into()),
            artist: Some("A".into()),
            track_number: Some(id as u32),
            cover: cover.cloned(),
            ..sample_track(id)
        }
    }

    fn vm_of(tracks: Vec<Track>) -> ViewModel {
        ViewModel::default().set_library(Arc::new(Library::new(tracks)), Utf8Path::new("/m"))
    }

    fn started(id: u64) -> Event {
        Event::PlaybackStarted {
            track_id: TrackId(id),
        }
    }

    /// Start the listed tracks at `start` and report the track as playing.
    fn play(vm: ViewModel, start: usize) -> ViewModel {
        let ids: Vec<TrackId> = vm.tracks.iter().map(|r| r.id).collect();
        let ev = started(ids[start].0);
        vm.start_list(&ids, start).apply(&ev)
    }

    #[test]
    fn shown_cover_is_the_first_among_the_listed_tracks() {
        let c = cover(3);
        let vm = vm_of(vec![
            at(1, "X", None),
            at(2, "X", Some(&c)),
            at(3, "Y", None),
        ]);
        assert_eq!(vm.shown_cover(), None, "nothing listed at the root");
        assert_eq!(vm.navigate(Step::Open(0)).shown_cover(), Some(c));
    }

    #[test]
    fn shown_cover_falls_back_to_another_format() {
        let c = cover(3);
        let vorbis = |id| Track {
            format: AudioFormat::VORBIS,
            track_number: Some(id as u32 - 10),
            ..at(id, "X", None)
        };
        let vm = vm_of(vec![
            at(1, "X", Some(&c)),
            vorbis(11),
            vorbis(12),
            at(3, "Y", None),
        ])
        .navigate(Step::Open(0))
        .navigate(Step::Format("Vorbis".into()));
        assert_eq!(vm.tracks.len(), 2, "the Vorbis tracks are listed");
        assert_eq!(vm.shown_cover(), Some(c));
    }

    #[test]
    fn playing_cover_is_the_tracks_own() {
        let (c, d) = (cover(3), cover(4));
        let vm = vm_of(vec![
            at(1, "X", Some(&c)),
            at(2, "X", Some(&d)),
            at(3, "Y", None),
        ])
        .navigate(Step::Open(0));
        let vm = play(vm, 0);
        assert_eq!(vm.playing_cover(), Some(c));
        assert_eq!(vm.apply(&started(2)).playing_cover(), Some(d));
    }

    #[test]
    fn playing_cover_falls_back_to_the_album() {
        let c = cover(3);
        let vm = vm_of(vec![
            at(1, "X", None),
            at(2, "X", Some(&c)),
            at(3, "Y", None),
        ])
        .navigate(Step::Open(0));
        assert_eq!(play(vm, 0).playing_cover(), Some(c));
    }

    #[test]
    fn playing_cover_survives_browsing_and_a_library_swap() {
        let (c, d) = (cover(3), cover(4));
        let vm = vm_of(vec![at(1, "X", Some(&c)), at(3, "Y", Some(&d))]).navigate(Step::Open(0));
        let vm = play(vm, 0).navigate(Step::Open(1));
        assert_eq!(vm.shown_cover(), Some(d));
        assert_eq!(vm.playing_cover(), Some(c.clone()));
        let other = Arc::new(Library::new(vec![at(9, "Z", None)]));
        let vm = vm.set_library(other, Utf8Path::new("/m"));
        assert_eq!(vm.playing_cover(), Some(c));
    }

    #[test]
    fn playing_cover_stays_between_tracks_and_ends_with_the_list() {
        let c = cover(3);
        let vm = vm_of(vec![
            at(1, "X", Some(&c)),
            at(2, "X", Some(&c)),
            at(3, "Y", None),
        ])
        .navigate(Step::Open(0));
        let ended = |id| Event::TrackEnded {
            track_id: TrackId(id),
        };
        let vm = play(vm, 0).apply(&ended(1));
        assert_eq!(vm.current_track, None);
        assert_eq!(vm.playing_cover(), Some(c));
        let vm = vm.apply(&started(2)).apply(&ended(2));
        assert_eq!(vm.playing_cover(), None);
    }

    #[test]
    fn playing_cover_is_none_when_stopped() {
        let c = cover(3);
        let vm = vm_of(vec![at(1, "X", Some(&c)), at(3, "Y", None)]).navigate(Step::Open(0));
        let vm = play(vm, 0).apply(&Event::PlaybackStopped);
        assert_eq!(vm.playing_cover(), None);
    }

    // ----- downloaded covers -----

    /// A track without an embedded cover, from the given release.
    fn released(id: u64, dir: &str, release: u128) -> Track {
        Track {
            release: Some(ReleaseId(release)),
            ..at(id, dir, None)
        }
    }

    #[test]
    fn a_downloaded_cover_shows() {
        let c = cover(3);
        let vm = vm_of(vec![released(1, "X", 7), released(3, "Y", 8)])
            .navigate(Step::Open(0))
            .add_cover(ReleaseId(7), c.clone());
        assert_eq!(vm.shown_cover(), Some(c));
    }

    #[test]
    fn an_embedded_cover_beats_a_downloaded_one() {
        // The Vorbis tracks are listed. Only the MP3 has a cover inside.
        let (embedded, downloaded) = (cover(3), cover(4));
        let vorbis = |id| Track {
            format: AudioFormat::VORBIS,
            track_number: Some(id as u32 - 10),
            ..released(id, "X", 7)
        };
        let vm = vm_of(vec![
            at(1, "X", Some(&embedded)),
            vorbis(11),
            vorbis(12),
            at(3, "Y", None),
        ])
        .navigate(Step::Open(0))
        .navigate(Step::Format("Vorbis".into()))
        .add_cover(ReleaseId(7), downloaded);
        assert_eq!(vm.tracks.len(), 2, "the Vorbis tracks are listed");
        assert_eq!(vm.shown_cover(), Some(embedded));
    }

    #[test]
    fn a_cover_is_wanted_only_when_none_shows() {
        let c = cover(3);
        let vm = vm_of(vec![
            released(1, "X", 7),
            Track {
                cover: Some(c.clone()),
                ..released(3, "Y", 8)
            },
        ]);
        assert_eq!(vm.wanted_cover(), None, "nothing listed at the root");
        let bare = vm.clone().navigate(Step::Open(0));
        assert_eq!(bare.wanted_cover(), Some(ReleaseId(7)));
        let embedded = vm.navigate(Step::Open(1));
        assert_eq!(embedded.wanted_cover(), None, "an embedded cover");
        let downloaded = bare.add_cover(ReleaseId(7), c);
        assert_eq!(downloaded.wanted_cover(), None, "a downloaded cover");
    }

    #[test]
    fn the_first_release_is_wanted() {
        let vm = vm_of(vec![
            at(1, "X", None),
            released(2, "X", 7),
            released(3, "X", 8),
            at(4, "Y", None),
        ])
        .navigate(Step::Open(0));
        assert_eq!(vm.wanted_cover(), Some(ReleaseId(7)));
    }

    #[test]
    fn a_late_cover_reaches_the_playing_album() {
        let c = cover(3);
        let vm = vm_of(vec![
            released(1, "X", 7),
            released(2, "X", 7),
            released(3, "Y", 8),
        ])
        .navigate(Step::Open(0));
        let vm = play(vm, 0)
            .navigate(Step::Open(1))
            .add_cover(ReleaseId(7), c.clone());
        assert_eq!(vm.shown_cover(), None, "Y is open");
        assert_eq!(vm.playing_cover(), Some(c.clone()));
        let vm = vm.apply(&Event::TrackEnded {
            track_id: TrackId(1),
        });
        assert_eq!(vm.current_track, None);
        assert_eq!(vm.playing_cover(), Some(c), "between two tracks");
    }

    #[test]
    fn a_late_cover_survives_a_library_swap() {
        let c = cover(3);
        let vm = vm_of(vec![released(1, "X", 7), released(3, "Y", 8)]).navigate(Step::Open(0));
        let other = Arc::new(Library::new(vec![at(9, "Z", None)]));
        let vm = play(vm, 0)
            .set_library(other, Utf8Path::new("/m"))
            .add_cover(ReleaseId(7), c.clone());
        assert_eq!(vm.playing_cover(), Some(c));
    }

    #[test]
    fn another_releases_cover_changes_nothing_shown() {
        let vm = vm_of(vec![released(1, "X", 7), released(3, "Y", 8)]).navigate(Step::Open(0));
        let vm = play(vm, 0).add_cover(ReleaseId(9), cover(3));
        assert_eq!((vm.shown_cover(), vm.playing_cover()), (None, None));
    }

    #[test]
    fn a_second_cover_for_a_release_is_ignored() {
        let (first, second) = (cover(3), cover(4));
        let vm = vm_of(vec![released(1, "X", 7), released(3, "Y", 8)])
            .navigate(Step::Open(0))
            .add_cover(ReleaseId(7), first.clone())
            .add_cover(ReleaseId(7), second);
        assert_eq!(vm.shown_cover(), Some(first));
    }

    // ----- now playing -----

    /// Albums X (1, 2) and Y (3), with X open.
    fn two_albums() -> ViewModel {
        vm_of(vec![at(1, "X", None), at(2, "X", None), at(3, "Y", None)]).navigate(Step::Open(0))
    }

    fn ended(id: u64) -> Event {
        Event::TrackEnded {
            track_id: TrackId(id),
        }
    }

    fn title(vm: &ViewModel) -> Option<&str> {
        vm.now.as_ref().map(|n| n.title.as_str())
    }

    #[test]
    fn now_playing_stays_between_tracks() {
        let vm = play(two_albums(), 0);
        let now = NowPlaying {
            id: TrackId(1),
            title: "t1".into(),
            subtitle: "A — X".into(),
            duration_ms: 1000,
        };
        assert_eq!(vm.now, Some(now));
        let vm = vm.apply(&ended(1));
        assert_eq!(title(&vm), Some("t1"), "the list is still going");
        assert_eq!(title(&vm.apply(&started(2))), Some("t2"));
    }

    #[test]
    fn now_playing_clears_when_the_list_ends_or_stops() {
        let vm = play(two_albums(), 1);
        assert_eq!(title(&vm), Some("t2"));
        assert_eq!(vm.clone().apply(&ended(2)).now, None);
        assert_eq!(vm.apply(&Event::PlaybackStopped).now, None);
    }

    #[test]
    fn now_playing_survives_another_library() {
        let other = Arc::new(Library::new(vec![at(9, "Z", None)]));
        let vm = play(two_albums(), 0).set_library(other, Utf8Path::new("/m"));
        assert_eq!(title(&vm), Some("t1"));
        let vm = vm.apply(&ended(1)).apply(&started(2));
        assert_eq!(title(&vm), Some("t2"), "from the list's own library");
    }

    #[test]
    fn the_playing_row_is_missing_when_another_album_is_open() {
        let vm = play(two_albums(), 1);
        assert_eq!(vm.playing_row(), 1);
        assert_eq!(vm.navigate(Step::Open(1)).playing_row(), -1);
    }

    #[test]
    fn a_new_year_is_not_counted_as_a_change() {
        let old = at(1, "X", None);
        let new = Track {
            year: Some(1964),
            ..old.clone()
        };
        assert_eq!(Change::of(Some(&old), Some(&new)), Change::default());
    }
}

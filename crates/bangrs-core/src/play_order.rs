//! Play order for an album, built in the UI and played by the engine.
//!
//! The engine keeps no failure counter. `ListTally` follows one play list
//! on the UI side, so the UI can say "All N tracks failed" when every
//! track in it failed.

use crate::event::Event;
use crate::library::{Track, TrackId};

/// Where a track sits in its album: disc (missing counts as 1), then track
/// number (missing sorts last). The same key `sort_tracks` uses inside a
/// folder.
pub fn album_position(track: &Track) -> (u32, u32) {
    (
        track.disc.unwrap_or(1),
        track.track_number.unwrap_or(u32::MAX),
    )
}

/// The `after` of `Command::SetList` when the user switches format
/// while `current` plays: every track of `album` (the album in the new
/// format, in play order) whose position comes after `current`'s.
pub fn upcoming_after<'a>(
    album: impl IntoIterator<Item = &'a Track>,
    current: &Track,
) -> Vec<TrackId> {
    let after = album_position(current);
    album
        .into_iter()
        .filter(|t| album_position(t) > after)
        .map(|t| t.id)
        .collect()
}

/// The other side of `upcoming_after`: every track of `album` whose
/// position comes before `current`'s.
pub fn played_before<'a>(
    album: impl IntoIterator<Item = &'a Track>,
    current: &Track,
) -> Vec<TrackId> {
    let here = album_position(current);
    album
        .into_iter()
        .filter(|t| album_position(t) < here)
        .map(|t| t.id)
        .collect()
}

/// One play list, followed on the UI side through the engine's events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListTally {
    last: TrackId,
    failed: usize,
    played: bool,
}

/// What a `ListTally` does with one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tally {
    /// The list goes on.
    Going(ListTally),
    /// The list is over. `Some` holds the "All N tracks failed" banner.
    Over(Option<String>),
}

impl ListTally {
    /// The tally for `Command::PlayList { tracks, start }`. `None` when
    /// the engine would ignore the list (`start` out of range).
    pub fn new(tracks: &[TrackId], start: usize) -> Option<Self> {
        tracks
            .get(start..)
            .and_then(<[TrackId]>::last)
            .map(|&last| Self {
                last,
                failed: 0,
                played: false,
            })
    }

    /// After a `Command::SetList` whose `after` is `upcoming`, while
    /// `current` plays: the list now ends with `upcoming`, or with
    /// `current` if it is empty.
    pub fn set_upcoming(self, upcoming: &[TrackId], current: TrackId) -> Self {
        Self {
            last: upcoming.last().copied().unwrap_or(current),
            ..self
        }
    }

    /// Follow one engine event.
    pub fn apply(self, ev: &Event) -> Tally {
        match ev {
            Event::PlaybackStarted { .. } => Tally::Going(Self {
                played: true,
                ..self
            }),
            Event::TrackFailed { track_id, reason } if *track_id == self.last => {
                Tally::Over(self.all_failed(reason))
            }
            Event::TrackFailed { .. } => Tally::Going(Self {
                failed: self.failed + 1,
                ..self
            }),
            Event::TrackEnded { track_id } if *track_id == self.last => Tally::Over(None),
            Event::PlaybackStopped | Event::FatalError(_) => Tally::Over(None),
            _ => Tally::Going(self),
        }
    }

    /// The banner when the last track failed too. A list of one keeps the
    /// plain `TrackFailed` banner.
    fn all_failed(&self, reason: &str) -> Option<String> {
        let failed = self.failed + 1;
        (!self.played && failed > 1).then(|| format!("All {failed} tracks failed. Last: {reason}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::AudioFormat;
    use camino::Utf8PathBuf;
    use std::time::Duration;

    fn track(id: u64, disc: Option<u32>, number: Option<u32>) -> Track {
        Track {
            id: TrackId(id),
            path: Utf8PathBuf::from(format!("/a/{id}.ogg")),
            title: format!("t{id}"),
            artist: None,
            album: None,
            duration: Duration::from_secs(1),
            sample_rate: 44100,
            channels: 2,
            replay_gain_db: None,
            disc,
            track_number: number,
            album_artist: None,
            format: AudioFormat::MP3,
            cover: None,
            release: None,
            year: None,
        }
    }

    /// Disc 1 tracks 1 to 3, then disc 2 tracks 1 and 2: ids 10 to 14.
    fn album() -> Vec<Track> {
        [(1, 1), (1, 2), (1, 3), (2, 1), (2, 2)]
            .iter()
            .zip(10..)
            .map(|(&(d, n), id)| track(id, Some(d), Some(n)))
            .collect()
    }

    fn ids(raw: &[u64]) -> Vec<TrackId> {
        raw.iter().copied().map(TrackId).collect()
    }

    fn failed(id: u64, reason: &str) -> Event {
        Event::TrackFailed {
            track_id: TrackId(id),
            reason: reason.into(),
        }
    }

    /// Feed `events` to a tally, stopping at the first `Over`.
    fn run(tally: ListTally, events: &[Event]) -> Tally {
        events
            .iter()
            .fold(Tally::Going(tally), |state, ev| match state {
                Tally::Going(t) => t.apply(ev),
                over => over,
            })
    }

    #[test]
    fn missing_disc_counts_as_disc_one() {
        assert_eq!(album_position(&track(1, None, Some(4))), (1, 4));
    }

    #[test]
    fn missing_track_number_sorts_last() {
        assert_eq!(album_position(&track(1, Some(2), None)), (2, u32::MAX));
    }

    #[test]
    fn upcoming_starts_after_the_current_position() {
        // Playing disc 1 track 2 in the old format (id 77).
        let current = track(77, Some(1), Some(2));
        assert_eq!(upcoming_after(&album(), &current), ids(&[12, 13, 14]));
    }

    #[test]
    fn upcoming_crosses_into_the_next_disc() {
        let current = track(77, Some(1), Some(3));
        assert_eq!(upcoming_after(&album(), &current), ids(&[13, 14]));
    }

    #[test]
    fn upcoming_after_the_last_track_is_empty() {
        let current = track(77, Some(2), Some(2));
        assert_eq!(upcoming_after(&album(), &current), ids(&[]));
    }

    #[test]
    fn upcoming_skips_a_position_the_new_format_lacks() {
        let gap: Vec<Track> = album()
            .into_iter()
            .filter(|t| t.id != TrackId(12))
            .collect();
        let current = track(77, Some(1), Some(2));
        assert_eq!(upcoming_after(&gap, &current), ids(&[13, 14]));
    }

    #[test]
    fn played_before_lists_the_tracks_ahead_of_current() {
        let current = track(77, Some(2), Some(1));
        assert_eq!(played_before(&album(), &current), ids(&[10, 11, 12]));
        let first = track(77, Some(1), Some(1));
        assert_eq!(played_before(&album(), &first), ids(&[]));
    }

    #[test]
    fn tally_needs_a_start_inside_the_list() {
        assert_eq!(ListTally::new(&ids(&[1, 2]), 2), None);
        assert!(ListTally::new(&ids(&[1, 2]), 1).is_some());
    }

    #[test]
    fn every_track_failed_gives_the_all_failed_banner() {
        let tally = ListTally::new(&ids(&[1, 2, 3]), 0).unwrap();
        let events = [failed(1, "a"), failed(2, "b"), failed(3, "gone")];
        assert_eq!(
            run(tally, &events),
            Tally::Over(Some("All 3 tracks failed. Last: gone".into()))
        );
    }

    #[test]
    fn count_starts_at_the_start_index() {
        let tally = ListTally::new(&ids(&[1, 2, 3]), 1).unwrap();
        let events = [failed(2, "b"), failed(3, "gone")];
        assert_eq!(
            run(tally, &events),
            Tally::Over(Some("All 2 tracks failed. Last: gone".into()))
        );
    }

    #[test]
    fn a_played_track_means_no_all_failed_banner() {
        let tally = ListTally::new(&ids(&[1, 2, 3]), 0).unwrap();
        let events = [
            Event::PlaybackStarted {
                track_id: TrackId(1),
            },
            Event::TrackEnded {
                track_id: TrackId(1),
            },
            failed(2, "b"),
            failed(3, "gone"),
        ];
        assert_eq!(run(tally, &events), Tally::Over(None));
    }

    #[test]
    fn one_track_list_keeps_the_plain_banner() {
        let tally = ListTally::new(&ids(&[1]), 0).unwrap();
        assert_eq!(run(tally, &[failed(1, "gone")]), Tally::Over(None));
    }

    #[test]
    fn last_track_ended_closes_the_tally() {
        let tally = ListTally::new(&ids(&[1, 2]), 1).unwrap();
        let events = [
            Event::PlaybackStarted {
                track_id: TrackId(2),
            },
            Event::TrackEnded {
                track_id: TrackId(2),
            },
        ];
        assert_eq!(run(tally, &events), Tally::Over(None));
    }

    #[test]
    fn stop_closes_the_tally() {
        let tally = ListTally::new(&ids(&[1, 2]), 0).unwrap();
        let events = [failed(1, "a"), Event::PlaybackStopped];
        assert_eq!(run(tally, &events), Tally::Over(None));
    }

    #[test]
    fn set_upcoming_moves_the_end_of_the_list() {
        let tally = ListTally::new(&ids(&[1, 2, 3]), 0)
            .unwrap()
            .set_upcoming(&ids(&[8, 9]), TrackId(1));
        let ended = |id| Event::TrackEnded {
            track_id: TrackId(id),
        };
        let events = [ended(1), ended(3), ended(8)];
        assert!(matches!(run(tally.clone(), &events), Tally::Going(_)));
        assert_eq!(run(tally, &[ended(9)]), Tally::Over(None));
    }

    #[test]
    fn empty_upcoming_ends_the_list_with_the_current_track() {
        let tally = ListTally::new(&ids(&[1, 2, 3]), 0)
            .unwrap()
            .set_upcoming(&[], TrackId(1));
        let events = [Event::TrackEnded {
            track_id: TrackId(1),
        }];
        assert_eq!(run(tally, &events), Tally::Over(None));
    }
}

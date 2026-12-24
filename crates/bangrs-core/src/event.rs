use crate::library::TrackId;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    PlaybackStarted {
        track_id: TrackId,
    },
    PlaybackPaused,
    PlaybackResumed,
    PlaybackStopped,
    TrackEnded {
        track_id: TrackId,
    },
    TrackFailed {
        track_id: TrackId,
        reason: String,
    },
    FatalError(String),
    /// Playback is stuttering: the sound card keeps running out of audio.
    /// `recent` is how many times in the engine's window. The track plays
    /// on.
    Starved {
        recent: u32,
    },
    PositionUpdate {
        ms: u64,
    },
}

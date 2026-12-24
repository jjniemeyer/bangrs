use bangrs_core::{Library, TrackId};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Play(TrackId),
    /// Play `tracks` in order from index `start`, then stop. Replaces any
    /// list in progress and starts at once. Ignored if `start` is out of
    /// range.
    PlayList {
        tracks: Vec<TrackId>,
        start: usize,
    },
    /// Replace every track around the current one. The current track and
    /// the buffer are untouched. Ignored when nothing is playing.
    SetList {
        before: Vec<TrackId>,
        after: Vec<TrackId>,
    },
    /// Start the next track that works. With none left, stop.
    Next,
    /// Restart the track if it is more than 3 s in, or is the first one.
    /// Otherwise start the nearest earlier track that works.
    Previous,
    Pause,
    Resume,
    Stop,
    Seek(Duration),
    SetLibrary(Arc<Library>),
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_library_variant_carries_library_only() {
        // Shape guard: the variant carries Arc<Library> and nothing else.
        // Drift toward carrying track_ids must break this construction/match.
        let lib = Arc::new(Library::new(Vec::new()));
        let cmd = Command::SetLibrary(lib.clone());
        match cmd {
            Command::SetLibrary(l) => assert!(Arc::ptr_eq(&l, &lib)),
            other => panic!("expected SetLibrary, got {other:?}"),
        }
    }
}

//! Wire-up helpers for selection vs. activation handling.
//!
//! Tests in `tests/wiring.rs` exercise these closures directly without a
//! Slint event loop. The `CommandSink` indirection lets tests record
//! commands without spinning up a real `PlayerHandle` / audio thread.

use bangrs_audio::{Command, HandleError};
use bangrs_core::TrackId;
use std::sync::Arc;

/// Anything that can accept playback commands. Implemented for
/// `bangrs_ui::PlayerHandle` in production and for a recording fake in tests.
pub trait CommandSink: Send + Sync {
    fn send(&self, cmd: Command) -> Result<(), HandleError>;
}

impl CommandSink for crate::PlayerHandle {
    fn send(&self, cmd: Command) -> Result<(), HandleError> {
        match cmd {
            Command::Play(id) => self.play(id),
            Command::PlayList { tracks, start } => self.play_list(tracks, start),
            Command::SetList { before, after } => self.set_list(before, after),
            Command::Next => self.next(),
            Command::Previous => self.previous(),
            Command::Pause => self.pause(),
            Command::Resume => self.resume(),
            Command::Stop => self.stop(),
            Command::Seek(d) => self.seek(d),
            Command::SetLibrary(lib) => self.set_library(lib),
            Command::Shutdown => Err(HandleError::ThreadClosed),
        }
    }
}

pub type SelectionHandler = Box<dyn Fn(i32) + Send + Sync>;
pub type ActivationHandler = Box<dyn Fn(i32) + Send + Sync>;

/// Construct the selection-changed and track-activated closures.
///
/// The returned `selection_handler` is a no-op for audio purposes — selection
/// alone never plays. The `activation_handler` sends `track_ids` as a
/// `Command::PlayList` starting at `idx`. Negative or out-of-bounds
/// indices are silently dropped (defensive — Slint can fire activation
/// during a `set_tracks` rebind).
pub fn wire_handlers(
    sink: Arc<dyn CommandSink>,
    track_ids: Arc<Vec<TrackId>>,
) -> (SelectionHandler, ActivationHandler) {
    let selection: SelectionHandler = Box::new(|_idx: i32| {});

    let activation: ActivationHandler = Box::new(move |idx: i32| {
        let start = usize::try_from(idx).ok().filter(|&i| i < track_ids.len());
        if let Some(start) = start {
            let _ = sink.send(Command::PlayList {
                tracks: track_ids.to_vec(),
                start,
            });
        }
    });

    (selection, activation)
}

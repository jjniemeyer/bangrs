use bangrs_audio::{Command, HandleError};
use bangrs_core::{Library, TrackId};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

#[derive(Clone)]
pub struct PlayerHandle {
    tx: mpsc::SyncSender<Command>,
    position: Arc<AtomicU64>,
}

fn send(tx: &mpsc::SyncSender<Command>, cmd: Command) -> Result<(), HandleError> {
    tx.try_send(cmd).map_err(|e| match e {
        mpsc::TrySendError::Full(_) => HandleError::QueueFull,
        mpsc::TrySendError::Disconnected(_) => HandleError::ThreadClosed,
    })
}

impl PlayerHandle {
    pub fn new(tx: mpsc::SyncSender<Command>, position: Arc<AtomicU64>) -> Self {
        Self { tx, position }
    }

    pub fn play(&self, track_id: TrackId) -> Result<(), HandleError> {
        send(&self.tx, Command::Play(track_id))
    }
    pub fn play_list(&self, tracks: Vec<TrackId>, start: usize) -> Result<(), HandleError> {
        send(&self.tx, Command::PlayList { tracks, start })
    }
    pub fn set_list(&self, before: Vec<TrackId>, after: Vec<TrackId>) -> Result<(), HandleError> {
        send(&self.tx, Command::SetList { before, after })
    }
    pub fn next(&self) -> Result<(), HandleError> {
        send(&self.tx, Command::Next)
    }
    pub fn previous(&self) -> Result<(), HandleError> {
        send(&self.tx, Command::Previous)
    }
    pub fn pause(&self) -> Result<(), HandleError> {
        send(&self.tx, Command::Pause)
    }
    pub fn resume(&self) -> Result<(), HandleError> {
        send(&self.tx, Command::Resume)
    }
    pub fn stop(&self) -> Result<(), HandleError> {
        send(&self.tx, Command::Stop)
    }
    /// The new position shows at once, so the bar doesn't jump back while
    /// the engine catches up.
    pub fn seek(&self, to: Duration) -> Result<(), HandleError> {
        send(&self.tx, Command::Seek(to))?;
        self.position
            .store(to.as_millis() as u64, Ordering::Relaxed);
        Ok(())
    }
    pub fn set_library(&self, lib: Arc<Library>) -> Result<(), HandleError> {
        send(&self.tx, Command::SetLibrary(lib))
    }
    pub fn position(&self) -> Duration {
        Duration::from_millis(self.position.load(Ordering::Relaxed))
    }
    pub fn shutdown(self) -> Result<(), HandleError> {
        send(&self.tx, Command::Shutdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_handle() -> (PlayerHandle, mpsc::Receiver<Command>) {
        let (tx, rx) = mpsc::sync_channel(32);
        let pos = Arc::new(AtomicU64::new(0));
        (PlayerHandle::new(tx, pos), rx)
    }

    #[test]
    fn play_sends_play_command() {
        let (h, rx) = fresh_handle();
        h.play(TrackId(5)).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Command::Play(TrackId(5)));
    }

    #[test]
    fn pause_sends_pause_command() {
        let (h, rx) = fresh_handle();
        h.pause().unwrap();
        assert_eq!(rx.try_recv().unwrap(), Command::Pause);
    }

    #[test]
    fn position_reads_atomic() {
        let (tx, _rx) = mpsc::sync_channel(32);
        let pos = Arc::new(AtomicU64::new(12_345));
        let h = PlayerHandle::new(tx, pos);
        assert_eq!(h.position(), Duration::from_millis(12_345));
    }

    #[test]
    fn handle_set_library_sends_command() {
        use bangrs_core::Library;
        let (h, rx) = fresh_handle();
        let lib = Arc::new(Library::new(Vec::new()));
        h.set_library(lib.clone()).unwrap();
        match rx.try_recv().unwrap() {
            Command::SetLibrary(l) => assert!(Arc::ptr_eq(&l, &lib)),
            other => panic!("expected SetLibrary, got {other:?}"),
        }
    }

    #[test]
    fn queue_full_returns_error() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let pos = Arc::new(AtomicU64::new(0));
        let h = PlayerHandle::new(tx, pos);
        h.pause().unwrap();
        // Second send fills the queue; third must fail with QueueFull
        assert_eq!(h.pause().err(), Some(HandleError::QueueFull));
    }

    #[test]
    fn play_list_sends_play_list_command() {
        let (h, rx) = fresh_handle();
        h.play_list(vec![TrackId(1), TrackId(2)], 1).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::PlayList {
                tracks: vec![TrackId(1), TrackId(2)],
                start: 1,
            }
        );
    }

    #[test]
    fn set_list_sends_set_list_command() {
        let (h, rx) = fresh_handle();
        h.set_list(vec![TrackId(6)], vec![TrackId(7)]).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Command::SetList {
                before: vec![TrackId(6)],
                after: vec![TrackId(7)],
            }
        );
    }

    #[test]
    fn next_and_previous_send_their_commands() {
        let (h, rx) = fresh_handle();
        h.next().unwrap();
        h.previous().unwrap();
        let sent: Vec<_> = rx.try_iter().collect();
        assert_eq!(sent, [Command::Next, Command::Previous]);
    }

    #[test]
    fn the_handle_shows_the_new_position_at_once() {
        let (h, rx) = fresh_handle();
        let to = Duration::from_millis(42_000);
        h.seek(to).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Command::Seek(to));
        assert_eq!(h.position(), to, "before the engine has seen it");
    }
}

//! Play lists through the real engine loop, without audio hardware.
//!
//! `run_with` drives a fake device whose output either holds what is
//! written (the engine fills about 250 ms and waits) or plays it at once
//! (the engine decodes straight through). The tracks are silent WAVs.
//! The tests assert the order of events. Time appears only as a generous
//! timeout on each wait.
//!
//! The fake output can also die, as a cpal stream does when its PipeWire
//! node is lost, and the fake device can refuse to open. The last tests
//! check that the engine reopens a dead output and plays on.
//!
//! The fake output can run dry too, as a starved ring or a late callback
//! makes a real one. The tests after those check when the engine calls
//! that stutter.

use bangrs_audio::negotiate::{ConfigRange, SampleFormat};
use bangrs_audio::{
    AudioError, Command, Device, Output, REOPEN_ATTEMPTS, STARVED_BAD_SECONDS, run_with,
};
use bangrs_core::{Event, Library, TrackId};
use bangrs_scan::{FilesystemScanner, Scanner};
use crossbeam_channel::Receiver;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);
const DEVICE_RATE: u32 = 48_000;

/// State shared between a test and its fake device.
#[derive(Default)]
struct Shared {
    /// `true`: the output plays everything at once.
    flowing: AtomicBool,
    /// The `rate_hz` of every `Device::open`.
    opens: Mutex<Vec<Option<u32>>>,
    /// Calls to `Output::clear`.
    clears: AtomicUsize,
    /// Outputs numbered below this have died. Each output is numbered by
    /// the `open` that made it.
    killed_below: AtomicUsize,
    /// `true`: `Device::open` fails, after recording the attempt.
    refusing: AtomicBool,
    /// The numbers of outputs that `start` was called on.
    started: Mutex<Vec<usize>>,
    /// What every output reports as its `dropouts`.
    dropouts: AtomicU64,
    /// Samples the output has played while not flowing.
    played: AtomicUsize,
}

struct FakeDevice(Arc<Shared>);

struct FakeOut {
    shared: Arc<Shared>,
    rate: u32,
    held: usize,
    live: bool,
    number: usize,
}

impl Device for FakeDevice {
    type Out = FakeOut;
    fn open(&mut self, rate_hz: Option<u32>) -> Result<FakeOut, AudioError> {
        let number = {
            let mut opens = self.0.opens.lock().unwrap();
            opens.push(rate_hz);
            opens.len() - 1
        };
        match self.0.refusing.load(Ordering::SeqCst) {
            true => Err(AudioError::Output("device refused to open".into())),
            false => Ok(FakeOut {
                shared: self.0.clone(),
                rate: rate_hz.unwrap_or(DEVICE_RATE),
                held: 0,
                live: false,
                number,
            }),
        }
    }
    fn supported(&self) -> Result<Vec<ConfigRange>, AudioError> {
        Ok(vec![ConfigRange {
            channels: 2,
            sample_format: SampleFormat::F32,
            min_rate_hz: 8_000,
            max_rate_hz: 192_000,
        }])
    }
}

impl FakeOut {
    fn flowing(&self) -> bool {
        self.shared.flowing.load(Ordering::SeqCst)
    }
}

impl Output for FakeOut {
    fn write(&mut self, samples: &[f32]) {
        self.held += samples.len();
    }
    fn buffered_samples(&self) -> usize {
        match self.flowing() {
            true => 0,
            false => self
                .held
                .saturating_sub(self.shared.played.load(Ordering::SeqCst)),
        }
    }
    fn clear(&mut self) {
        self.held = 0;
        self.live = false;
        self.shared.played.store(0, Ordering::SeqCst);
        self.shared.clears.fetch_add(1, Ordering::SeqCst);
    }
    fn start(&mut self) {
        if !self.live {
            self.shared.started.lock().unwrap().push(self.number);
        }
        self.live = true;
    }
    fn is_live(&self) -> bool {
        self.live
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        2
    }
    fn failed(&self) -> bool {
        self.number < self.shared.killed_below.load(Ordering::SeqCst)
    }
    fn dropouts(&self) -> u64 {
        self.shared.dropouts.load(Ordering::SeqCst)
    }
}

/// A silent 16-bit stereo WAV of `secs` seconds at `rate` Hz.
fn write_wav(path: &Path, rate: u32, secs: u32) {
    let data_len = rate * 4 * secs;
    let bytes = [
        b"RIFF".to_vec(),
        (36 + data_len).to_le_bytes().to_vec(),
        b"WAVEfmt ".to_vec(),
        16u32.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        2u16.to_le_bytes().to_vec(),
        rate.to_le_bytes().to_vec(),
        (rate * 4).to_le_bytes().to_vec(),
        4u16.to_le_bytes().to_vec(),
        16u16.to_le_bytes().to_vec(),
        b"data".to_vec(),
        data_len.to_le_bytes().to_vec(),
        vec![0u8; data_len as usize],
    ]
    .concat();
    std::fs::write(path, bytes).unwrap();
}

/// An engine on a fake device, with one silent WAV per rate in `rates`
/// plus a sentinel track. `ids[i]` is the track written with `rates[i]`.
struct Rig {
    _dir: tempfile::TempDir,
    ids: Vec<TrackId>,
    sentinel: TrackId,
    cmd: mpsc::SyncSender<Command>,
    events: Receiver<Event>,
    shared: Arc<Shared>,
    position: Arc<AtomicU64>,
}

impl Rig {
    fn new(rates: &[u32]) -> Self {
        let tracks: Vec<_> = rates.iter().map(|&rate| (rate, 1)).collect();
        Self::timed(&tracks)
    }

    /// Like `new`, with a length in seconds for each rate.
    fn timed(files: &[(u32, u32)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        files
            .iter()
            .chain([&(DEVICE_RATE, 1)])
            .enumerate()
            .for_each(|(i, &(rate, secs))| {
                let path = dir.path().join(format!("t{i:02}.wav"));
                write_wav(&path, rate, secs)
            });
        Self::over(dir)
    }

    /// An engine for the files in `dir`. The scanner walks by file name,
    /// so ids come out in that order, with the sentinel last.
    fn over(dir: tempfile::TempDir) -> Self {
        let tracks: Vec<_> = FilesystemScanner::new()
            .scan(dir.path())
            .map(Result::unwrap)
            .collect();
        let mut ids: Vec<TrackId> = tracks.iter().map(|t| t.id).collect();
        let sentinel = ids.pop().unwrap();

        let shared = Arc::new(Shared::default());
        let (cmd, cmd_rx) = mpsc::sync_channel(32);
        let (ev_tx, events) = crossbeam_channel::unbounded();
        let device = FakeDevice(shared.clone());
        let library = Arc::new(Library::new(tracks));
        let position = Arc::new(AtomicU64::new(0));
        let pos = position.clone();
        std::thread::spawn(move || run_with(device, library, cmd_rx, ev_tx, pos));
        Self {
            _dir: dir,
            ids,
            sentinel,
            cmd,
            events,
            shared,
            position,
        }
    }

    fn send(&self, command: Command) {
        self.cmd.send(command).unwrap();
    }

    fn play_list(&self, start: usize) {
        self.send(Command::PlayList {
            tracks: self.ids.clone(),
            start,
        });
    }

    /// Let the output play everything it is given from now on.
    fn flow(&self) {
        self.shared.flowing.store(true, Ordering::SeqCst);
    }

    /// Let the output play `secs` of what it was given.
    fn play_out(&self, secs: usize) {
        let samples = secs * DEVICE_RATE as usize * 2;
        self.shared.played.store(samples, Ordering::SeqCst);
    }

    /// Wait for a position past `ms`.
    fn wait_past(&self, ms: u64) {
        let deadline = Instant::now() + TIMEOUT;
        let reached = std::iter::from_fn(|| self.events.recv_deadline(deadline).ok()).any(|e| {
            matches!(
                e,
                Event::PositionUpdate { ms: at } if at > ms
            )
        });
        assert!(reached, "no position past {ms} ms within {TIMEOUT:?}");
    }

    /// Delete track `i`'s file, so opening it fails.
    fn break_track(&self, i: usize) {
        let path = self._dir.path().join(format!("t{i:02}.wav"));
        std::fs::remove_file(path).unwrap();
    }

    /// The next event other than `PositionUpdate`.
    fn next(&self) -> Event {
        // One deadline for the whole wait: a loaded track sends
        // `PositionUpdate`s forever, so a per-receive timeout never fires.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(Event::PositionUpdate { .. }) => {}
                Ok(event) => return event,
                Err(e) => panic!("no event within {TIMEOUT:?}: {e}"),
            }
        }
    }

    /// The next `n` events other than `PositionUpdate`.
    fn take(&self, n: usize) -> Vec<Event> {
        (0..n).map(|_| self.next()).collect()
    }

    /// Plays the sentinel and checks that it is the next thing to start.
    /// Anything the engine would still do on its own comes before it.
    fn assert_nothing_more(&self) {
        self.send(Command::Play(self.sentinel));
        assert_eq!(self.next(), started(self.sentinel));
    }

    fn clears(&self) -> usize {
        self.shared.clears.load(Ordering::SeqCst)
    }

    fn opens(&self) -> Vec<Option<u32>> {
        self.shared.opens.lock().unwrap().clone()
    }

    /// Kill every output opened so far, as losing the PipeWire node does.
    fn kill(&self) {
        let opened = self.opens().len();
        self.shared.killed_below.store(opened, Ordering::SeqCst);
    }

    /// Make `Device::open` fail (`true`) or succeed (`false`).
    fn refuse_opens(&self, refusing: bool) {
        self.shared.refusing.store(refusing, Ordering::SeqCst);
    }

    /// Wait until the device has been opened `n` times in all.
    fn wait_for_opens(&self, n: usize) {
        let deadline = Instant::now() + TIMEOUT;
        while self.opens().len() < n {
            assert!(
                Instant::now() < deadline,
                "{} opens within {TIMEOUT:?}, wanted {n}",
                self.opens().len()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn started_outputs(&self) -> Vec<usize> {
        self.shared.started.lock().unwrap().clone()
    }

    /// Wait until output `number` has gone live. Check this before
    /// `flow`: a flowing output never fills, so it is never started.
    fn wait_for_start(&self, number: usize) {
        let deadline = Instant::now() + TIMEOUT;
        while !self.started_outputs().contains(&number) {
            assert!(
                Instant::now() < deadline,
                "output {number} not live within {TIMEOUT:?}: {:?}",
                self.started_outputs()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Rig {
    /// Run the output dry four times in each of `STARVED_BAD_SECONDS`
    /// seconds: stutter that goes on. Returns the dropouts added.
    fn stutter(&self) -> u32 {
        // Let the engine take its starting count first.
        std::thread::sleep(Duration::from_millis(100));
        (0..STARVED_BAD_SECONDS).for_each(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(1050));
            }
            self.shared.dropouts.fetch_add(4, Ordering::SeqCst);
        });
        // Longer than the engine's slowest poll.
        std::thread::sleep(Duration::from_millis(100));
        4 * STARVED_BAD_SECONDS as u32
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.cmd.send(Command::Shutdown);
    }
}

fn started(track_id: TrackId) -> Event {
    Event::PlaybackStarted { track_id }
}

fn ended(track_id: TrackId) -> Event {
    Event::TrackEnded { track_id }
}

/// Each event as a letter and its track: `S`tarted, `E`nded, `F`ailed.
/// Lets tests compare `TrackFailed` without its reason text.
fn shape(events: &[Event]) -> Vec<(char, TrackId)> {
    events
        .iter()
        .map(|e| match e {
            Event::PlaybackStarted { track_id } => ('S', *track_id),
            Event::TrackEnded { track_id } => ('E', *track_id),
            Event::TrackFailed { track_id, .. } => ('F', *track_id),
            other => panic!("unexpected event {other:?}"),
        })
        .collect()
}

#[test]
fn list_plays_in_order_then_stops() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.play_list(0);
    assert_eq!(
        rig.take(6),
        [
            started(a),
            ended(a),
            started(b),
            ended(b),
            started(c),
            ended(c)
        ]
    );
    rig.assert_nothing_more();
}

#[test]
fn list_starts_at_the_start_index() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [_, b, c] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.play_list(1);
    assert_eq!(rig.take(4), [started(b), ended(b), started(c), ended(c)]);
    rig.assert_nothing_more();
}

#[test]
fn play_is_a_list_of_one() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, _] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.send(Command::Play(a));
    assert_eq!(rig.take(2), [started(a), ended(a)]);
    rig.assert_nothing_more();
}

#[test]
fn start_past_the_end_is_ignored() {
    let rig = Rig::new(&[48_000]);
    rig.flow();
    rig.play_list(1);
    rig.assert_nothing_more();
}

#[test]
fn next_track_fills_the_same_buffer() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.play_list(0);
    assert_eq!(rig.take(4), [started(a), ended(a), started(b), ended(b)]);
    // `clear` ran once, for the `PlayList`, and never between tracks.
    assert_eq!(rig.clears(), 1);
}

#[test]
fn rate_change_reopens_the_device_between_tracks() {
    let rig = Rig::new(&[48_000, 44_100]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.play_list(0);
    assert_eq!(rig.take(4), [started(a), ended(a), started(b), ended(b)]);
    assert_eq!(rig.opens(), [None, Some(44_100)]);
    assert_eq!(rig.clears(), 1);
}

#[test]
fn failed_track_is_skipped() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    rig.break_track(1);
    rig.flow();
    rig.play_list(0);
    assert_eq!(
        shape(&rig.take(5)),
        [('S', a), ('E', a), ('F', b), ('S', c), ('E', c)]
    );
    rig.assert_nothing_more();
}

#[test]
fn failures_never_stop_the_list_early() {
    // No limit on failures in a row: four fail, the fifth plays.
    let rig = Rig::new(&[48_000; 5]);
    let ids = rig.ids.clone();
    (0..4).for_each(|i| rig.break_track(i));
    rig.flow();
    rig.play_list(0);
    let expected: Vec<_> = ids[..4]
        .iter()
        .map(|&id| ('F', id))
        .chain([('S', ids[4]), ('E', ids[4])])
        .collect();
    assert_eq!(shape(&rig.take(6)), expected);
    rig.assert_nothing_more();
}

#[test]
fn every_track_failing_ends_the_list() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    (0..2).for_each(|i| rig.break_track(i));
    rig.flow();
    rig.play_list(0);
    assert_eq!(shape(&rig.take(2)), [('F', a), ('F', b)]);
    rig.assert_nothing_more();
}

#[test]
fn unknown_id_is_skipped() {
    let rig = Rig::new(&[48_000]);
    let [a] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.send(Command::PlayList {
        tracks: vec![TrackId(9_999), a],
        start: 0,
    });
    assert_eq!(
        shape(&rig.take(3)),
        [('F', TrackId(9_999)), ('S', a), ('E', a)]
    );
    rig.assert_nothing_more();
}

#[test]
fn stop_ends_the_list() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, ..] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Stop);
    assert_eq!(rig.next(), Event::PlaybackStopped);
    rig.flow();
    rig.send(Command::Resume);
    rig.assert_nothing_more();
}

#[test]
fn pause_and_resume_keep_the_place() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.flow();
    rig.send(Command::Resume);
    assert_eq!(
        rig.take(4),
        [Event::PlaybackResumed, ended(a), started(b), ended(b)]
    );
    rig.assert_nothing_more();
}

#[test]
fn new_list_replaces_the_old_one() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, _, c] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.play_list(2);
    assert_eq!(rig.next(), started(c));
    rig.flow();
    assert_eq!(rig.next(), ended(c));
    assert_eq!(rig.clears(), 2, "a new list clears the buffer");
    rig.assert_nothing_more();
}

#[test]
fn set_list_replaces_what_follows() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, _, c] = rig.ids[..] else { panic!() };
    rig.send(Command::PlayList {
        tracks: rig.ids[..2].to_vec(),
        start: 0,
    });
    assert_eq!(rig.next(), started(a));
    rig.send(Command::SetList {
        before: vec![],
        after: vec![c],
    });
    // Pause is a barrier: once it is seen, SetList has been handled.
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.flow();
    rig.send(Command::Resume);
    assert_eq!(
        rig.take(4),
        [Event::PlaybackResumed, ended(a), started(c), ended(c)]
    );
    assert_eq!(rig.clears(), 1, "the current track and buffer are kept");
    rig.assert_nothing_more();
}

#[test]
fn empty_sides_end_after_the_current_track() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, _] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::SetList {
        before: vec![],
        after: vec![],
    });
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.flow();
    rig.send(Command::Resume);
    assert_eq!(rig.take(2), [Event::PlaybackResumed, ended(a)]);
    rig.assert_nothing_more();
}

#[test]
fn set_list_while_stopped_is_ignored() {
    let rig = Rig::new(&[48_000]);
    let [a] = rig.ids[..] else { panic!() };
    rig.flow();
    rig.send(Command::SetList {
        before: vec![a],
        after: vec![a],
    });
    rig.assert_nothing_more();
}

#[test]
fn list_plays_on_after_a_library_swap() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::SetLibrary(Arc::new(Library::new(vec![]))));
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.flow();
    rig.send(Command::Resume);
    assert_eq!(
        rig.take(4),
        [Event::PlaybackResumed, ended(a), started(b), ended(b)]
    );
}

#[test]
fn dead_output_is_reopened_at_its_rate_and_the_list_plays_on() {
    let rig = Rig::new(&[44_100, 44_100]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.kill();
    rig.wait_for_opens(3);
    rig.wait_for_start(2);
    rig.flow();
    assert_eq!(rig.take(3), [ended(a), started(b), ended(b)]);
    assert_eq!(rig.opens(), [None, Some(44_100), Some(44_100)]);
    rig.assert_nothing_more();
}

#[test]
fn refused_reopens_are_retried_with_a_pause_between() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.refuse_opens(true);
    rig.kill();
    rig.wait_for_opens(2);
    // A retry right away would hammer a missing device.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(rig.opens().len(), 2, "retried without a pause");
    rig.wait_for_opens(3);
    rig.refuse_opens(false);
    rig.flow();
    assert_eq!(rig.take(3), [ended(a), started(b), ended(b)]);
    assert!(rig.opens()[1..].iter().all(|&r| r == Some(48_000)));
    rig.assert_nothing_more();
}

#[test]
fn device_that_stays_gone_stops_the_list_with_an_error() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, _] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.refuse_opens(true);
    rig.kill();
    assert!(
        matches!(rig.next(), Event::FatalError(_)),
        "expected FatalError once reopening is given up"
    );
    assert_eq!(rig.opens().len(), 1 + REOPEN_ATTEMPTS);
    // The engine is still running: once the device is back, Play
    // reopens it and plays.
    rig.refuse_opens(false);
    rig.flow();
    rig.assert_nothing_more();
}

#[test]
fn output_lost_while_stopped_is_reopened_without_an_error() {
    let rig = Rig::new(&[48_000]);
    // The engine opens its first output on its own thread.
    rig.wait_for_opens(1);
    rig.refuse_opens(true);
    rig.kill();
    rig.wait_for_opens(1 + REOPEN_ATTEMPTS);
    rig.refuse_opens(false);
    rig.flow();
    // The sentinel's start must be the next event: no `FatalError` first.
    rig.assert_nothing_more();
}

#[test]
fn output_lost_while_paused_is_reopened_and_resume_plays_on() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.kill();
    rig.wait_for_opens(2);
    rig.flow();
    rig.send(Command::Resume);
    assert_eq!(
        rig.take(4),
        [Event::PlaybackResumed, ended(a), started(b), ended(b)]
    );
    rig.assert_nothing_more();
}

#[test]
fn stutter_that_goes_on_is_reported_while_the_track_plays_on() {
    let rig = Rig::new(&[48_000]);
    let [a] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.wait_for_start(0);
    let recent = rig.stutter();
    assert_eq!(rig.next(), Event::Starved { recent });
    rig.flow();
    assert_eq!(rig.next(), ended(a));
    rig.assert_nothing_more();
}

// A paused stream stays live and drains its ring dry. That is silence
// the user asked for.
#[test]
fn an_output_that_runs_dry_while_paused_is_not_stutter() {
    let rig = Rig::new(&[48_000]);
    let [a] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.wait_for_start(0);
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.stutter();
    rig.send(Command::Resume);
    rig.flow();
    assert_eq!(rig.take(2), [Event::PlaybackResumed, ended(a)]);
    rig.assert_nothing_more();
}

// So does a stream whose list has ended.
#[test]
fn an_output_that_runs_dry_after_the_list_is_not_stutter() {
    let rig = Rig::new(&[48_000]);
    let [a] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.flow();
    assert_eq!(rig.next(), ended(a));
    rig.stutter();
    rig.assert_nothing_more();
}

// ----- Next and Previous -----

#[test]
fn next_starts_the_following_track() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, _] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Next);
    assert_eq!(rig.next(), started(b));
    assert_eq!(rig.clears(), 2, "a skip clears the buffer");
}

#[test]
fn next_on_the_last_track_stops() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [_, b] = rig.ids[..] else { panic!() };
    rig.play_list(1);
    assert_eq!(rig.next(), started(b));
    rig.send(Command::Next);
    assert_eq!(rig.next(), Event::PlaybackStopped);
    rig.flow();
    rig.assert_nothing_more();
}

#[test]
fn previous_starts_the_earlier_track() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, _] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Next);
    assert_eq!(rig.next(), started(b));
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(a));
}

#[test]
fn previous_reaches_before_the_start_index() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    rig.play_list(2);
    assert_eq!(rig.next(), started(c));
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(b));
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(a));
}

#[test]
fn previous_on_the_first_track_restarts_it() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, _] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(a));
    assert_eq!(rig.clears(), 2);
}

#[test]
fn previous_after_three_seconds_restarts() {
    let rig = Rig::timed(&[(48_000, 1), (48_000, 5)]);
    let [_, b] = rig.ids[..] else { panic!() };
    rig.play_list(1);
    assert_eq!(rig.next(), started(b));
    rig.wait_for_start(0);
    rig.play_out(4);
    rig.wait_past(3_500);
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(b));
}

#[test]
fn next_and_previous_while_paused_start_playing() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [_, b, c] = rig.ids[..] else { panic!() };
    rig.play_list(1);
    assert_eq!(rig.next(), started(b));
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.send(Command::Next);
    assert_eq!(rig.next(), started(c));
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(b));
    rig.flow();
    assert_eq!(rig.take(3), [ended(b), started(c), ended(c)]);
}

#[test]
fn next_and_previous_while_stopped_are_ignored() {
    let rig = Rig::new(&[48_000, 48_000]);
    let [a, _] = rig.ids[..] else { panic!() };
    rig.send(Command::Next);
    rig.send(Command::Previous);
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Stop);
    assert_eq!(rig.next(), Event::PlaybackStopped);
    rig.send(Command::Next);
    rig.send(Command::Previous);
    rig.flow();
    rig.assert_nothing_more();
}

#[test]
fn next_passes_over_a_failed_track() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    rig.break_track(1);
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.send(Command::Next);
    assert_eq!(shape(&rig.take(2)), [('F', b), ('S', c)]);
}

#[test]
fn previous_passes_over_a_failed_track_backwards() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    rig.break_track(1);
    rig.play_list(2);
    assert_eq!(rig.next(), started(c));
    rig.send(Command::Previous);
    assert_eq!(shape(&rig.take(2)), [('F', b), ('S', a)]);
}

#[test]
fn previous_with_no_working_earlier_track_restarts() {
    let rig = Rig::new(&[48_000, 48_000, 48_000]);
    let [a, b, c] = rig.ids[..] else { panic!() };
    (0..2).for_each(|i| rig.break_track(i));
    rig.play_list(2);
    assert_eq!(rig.next(), started(c));
    rig.send(Command::Previous);
    assert_eq!(shape(&rig.take(3)), [('F', b), ('F', a), ('S', c)]);
}

#[test]
fn set_list_rewrites_both_sides() {
    let rig = Rig::new(&[48_000; 5]);
    let [a, b, c, d, e] = rig.ids[..] else {
        panic!()
    };
    rig.send(Command::PlayList {
        tracks: vec![a, b, c],
        start: 1,
    });
    assert_eq!(rig.next(), started(b));
    rig.send(Command::SetList {
        before: vec![d],
        after: vec![e],
    });
    rig.send(Command::Previous);
    assert_eq!(rig.next(), started(d));
    rig.send(Command::Next);
    assert_eq!(rig.next(), started(b));
    rig.send(Command::Next);
    assert_eq!(rig.next(), started(e));
}

// ----- seeking -----
//
// The output holds what it is given unless told to flow, so without a
// seek the position stays at about 250 ms.

impl Rig {
    /// One 10 s track, playing.
    fn playing_10s() -> Self {
        let rig = Rig::timed(&[(48_000, 10)]);
        rig.play_list(0);
        assert_eq!(rig.next(), started(rig.ids[0]));
        rig
    }

    fn seek_ms(&self, ms: u64) {
        self.send(Command::Seek(Duration::from_millis(ms)));
    }

    /// Wait until the shared position is within `range`. It is stored
    /// while paused too, when no `PositionUpdate` is sent.
    fn wait_within(&self, range: std::ops::RangeInclusive<u64>) {
        let deadline = Instant::now() + TIMEOUT;
        while !range.contains(&self.position.load(Ordering::SeqCst)) {
            assert!(
                Instant::now() < deadline,
                "at {} ms, wanted {range:?}",
                self.position.load(Ordering::SeqCst)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn seek_moves_the_position() {
    let rig = Rig::playing_10s();
    rig.seek_ms(5_000);
    rig.wait_past(4_950);
    rig.seek_ms(1_000);
    rig.wait_within(950..=1_400);
}

#[test]
fn seek_drops_the_buffered_audio() {
    let rig = Rig::playing_10s();
    rig.wait_past(200);
    let before = rig.clears();
    rig.seek_ms(5_000);
    rig.wait_past(4_950);
    assert_eq!(rig.clears(), before + 1);
}

#[test]
fn seek_while_paused_moves_and_stays_paused() {
    let rig = Rig::playing_10s();
    rig.send(Command::Pause);
    assert_eq!(rig.next(), Event::PlaybackPaused);
    rig.seek_ms(5_000);
    // A playing engine would fill its buffer and go on to about 5250.
    rig.wait_within(4_950..=5_000);
    std::thread::sleep(Duration::from_millis(150));
    rig.wait_within(4_950..=5_000);
    rig.send(Command::Resume);
    assert_eq!(rig.next(), Event::PlaybackResumed);
    rig.wait_past(5_100);
}

#[test]
fn seek_to_the_end_starts_the_next_track() {
    let rig = Rig::timed(&[(48_000, 10), (48_000, 1)]);
    let [a, b] = rig.ids[..] else { panic!() };
    rig.play_list(0);
    assert_eq!(rig.next(), started(a));
    rig.seek_ms(10_000);
    assert_eq!(rig.take(2), [ended(a), started(b)]);
}

#[test]
fn seek_while_stopped_is_ignored() {
    let rig = Rig::new(&[48_000]);
    rig.seek_ms(500);
    rig.assert_nothing_more();
}

#[test]
fn seek_works_in_an_ogg_file() {
    let dir = tempfile::tempdir().unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../bangrs-scan/tests/fixtures/sine-550-1s.ogg");
    std::fs::copy(fixture, dir.path().join("t00.ogg")).unwrap();
    write_wav(&dir.path().join("t01.wav"), DEVICE_RATE, 1);
    let rig = Rig::over(dir);
    rig.play_list(0);
    assert_eq!(rig.next(), started(rig.ids[0]));
    rig.seek_ms(600);
    rig.wait_past(550);
}

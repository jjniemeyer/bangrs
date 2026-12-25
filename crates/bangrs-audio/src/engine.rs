use crate::command::Command;
use crate::error::AudioError;
use crate::negotiate::{ConfigRange, SampleFormat, negotiate_config};
use crate::output::{CpalOutput, Output, Volume, collect_supported_configs};
use bangrs_core::{Event, Library, Track, TrackId};
use crossbeam_channel::Sender;
use std::collections::VecDeque;
use std::fs::File;
use std::sync::mpsc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, Decoder};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub trait AudioEngine: Send {
    fn run(
        self,
        library: Arc<Library>,
        rx: mpsc::Receiver<Command>,
        tx: Sender<Event>,
        position: Arc<AtomicU64>,
    );
}

#[derive(Default)]
pub struct CpalEngine {
    pub volume: Volume,
}

struct ActiveTrack {
    id: TrackId,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_rate: u32,
    frames_played: u64,
}

fn open_track(track: &Track) -> Result<ActiveTrack, String> {
    let file = File::open(track.path.as_std_path()).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = track.path.extension() {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let format = probed.format;
    let selected = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "no decodable track".to_string())?;
    let track_id = selected.id;
    let sample_rate = selected.codec_params.sample_rate.unwrap_or(0);
    let decoder = symphonia::default::get_codecs()
        .make(&selected.codec_params, &Default::default())
        .map_err(|e| e.to_string())?;
    Ok(ActiveTrack {
        id: track.id,
        format,
        decoder,
        track_id,
        sample_rate,
        frames_played: 0,
    })
}

impl ActiveTrack {
    /// How far decoding is into the track.
    fn position_ms(&self) -> u64 {
        self.frames_played.saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    /// Go to the packet that holds `to`, so it can land slightly early.
    /// Past the end counts as the last frame.
    fn seek(&mut self, to: Duration) -> Result<(), SymphoniaError> {
        let (start, last) = self
            .format
            .tracks()
            .iter()
            .find(|t| t.id == self.track_id)
            .map(|t| &t.codec_params)
            .map_or((0, u64::MAX), |p| {
                let last = p.n_frames.map(|n| n.saturating_sub(1));
                (p.start_ts, last.unwrap_or(u64::MAX))
            });
        let frame = to.as_secs_f64() * f64::from(self.sample_rate);
        let found = self.format.seek(
            SeekMode::Accurate,
            SeekTo::TimeStamp {
                ts: start.saturating_add((frame as u64).min(last)),
                track_id: self.track_id,
            },
        )?;
        self.decoder.reset();
        self.frames_played = found.actual_ts.saturating_sub(start);
        Ok(())
    }
}

/// Move the active track, if there is one, and drop what was buffered.
/// Otherwise about 250 ms from the old place would play first.
fn seek_active<O: Output>(
    active: &mut Option<ActiveTrack>,
    output: &mut O,
    position: &AtomicU64,
    to: Duration,
) {
    active.iter_mut().for_each(|track| {
        // Before the seek, which may wait for the disk.
        position.store(to.as_millis() as u64, Ordering::Relaxed);
        match track.seek(to) {
            Ok(()) => output.clear(),
            Err(e) => tracing::warn!("couldn't seek: {e}"),
        }
        position.store(track.position_ms(), Ordering::Relaxed);
    });
}

enum DecodeStep {
    Wrote,
    EndOfStream,
    Failed(String),
}

fn decode_one<O: Output>(active: &mut ActiveTrack, output: &mut O) -> DecodeStep {
    let packet = loop {
        match active.format.next_packet() {
            Ok(p) if p.track_id() == active.track_id => break p,
            Ok(_) => continue,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return DecodeStep::EndOfStream;
            }
            Err(SymphoniaError::ResetRequired) => {
                return DecodeStep::EndOfStream;
            }
            Err(e) => return DecodeStep::Failed(e.to_string()),
        }
    };

    let decoded = match active.decoder.decode(&packet) {
        Ok(d) => d,
        Err(SymphoniaError::DecodeError(msg)) => {
            tracing::warn!("decode error (skipping packet): {msg}");
            return DecodeStep::Wrote;
        }
        Err(e) => return DecodeStep::Failed(e.to_string()),
    };
    let spec = *decoded.spec();
    let frames = decoded.frames();
    if frames == 0 {
        return DecodeStep::Wrote;
    }
    let mut sample_buf = SampleBuffer::<f32>::new(frames as u64, spec);
    sample_buf.copy_interleaved_ref(decoded);

    let samples = sample_buf.samples();
    let out_channels = output.channels() as usize;
    let src_channels = spec.channels.count();

    if src_channels == out_channels {
        output.write(samples);
    } else if src_channels == 1 && out_channels >= 1 {
        let mut up = Vec::with_capacity(frames * out_channels);
        for &s in samples {
            for _ in 0..out_channels {
                up.push(s);
            }
        }
        output.write(&up);
    } else if src_channels == 2 && out_channels == 1 {
        let down: Vec<f32> = samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[l, r]| (l + r) * 0.5)
            .collect();
        output.write(&down);
    } else {
        let mut mixed = Vec::with_capacity(frames * out_channels);
        for chunk in samples.chunks(src_channels) {
            let mono: f32 = chunk.iter().sum::<f32>() / src_channels as f32;
            for _ in 0..out_channels {
                mixed.push(mono);
            }
        }
        output.write(&mixed);
    }

    active.frames_played += frames as u64;
    DecodeStep::Wrote
}

impl AudioEngine for CpalEngine {
    fn run(
        self,
        library: Arc<Library>,
        rx: mpsc::Receiver<Command>,
        tx: Sender<Event>,
        position: Arc<AtomicU64>,
    ) {
        let device = CpalDevice {
            stream: None,
            volume: self.volume,
        };
        run_with(device, library, rx, tx, position);
    }
}

/// Where the engine plays to. `CpalDevice` opens the sound card. Tests
/// pass a fake, so the engine loop runs without audio hardware.
pub trait Device {
    type Out: Output;
    /// Open an output at `rate_hz`, or at the device default for `None`.
    /// Whatever stream was open before is closed first.
    fn open(&mut self, rate_hz: Option<u32>) -> Result<Self::Out, AudioError>;
    /// The configurations the device supports, for `negotiate_config`.
    fn supported(&self) -> Result<Vec<ConfigRange>, AudioError>;
}

/// The default sound card through cpal. It holds the open stream, which
/// is `!Send`, so it is built on the engine thread.
#[derive(Default)]
pub struct CpalDevice {
    stream: Option<cpal::Stream>,
    volume: Volume,
}

impl Device for CpalDevice {
    type Out = CpalOutput;
    fn open(&mut self, rate_hz: Option<u32>) -> Result<CpalOutput, AudioError> {
        self.stream = None;
        let (output, stream) = CpalOutput::new(rate_hz, &self.volume)?;
        self.stream = Some(stream);
        Ok(output)
    }
    fn supported(&self) -> Result<Vec<ConfigRange>, AudioError> {
        collect_supported_configs()
    }
}

/// Reopen attempts in a row before the engine gives up on a dead
/// output. It then stops the list and sends `FatalError`. The next
/// `PlayList` tries again.
pub const REOPEN_ATTEMPTS: usize = 5;

/// The pause after each reopen, so a missing device isn't hammered, and
/// how long a reopened output must stay up before the count starts over.
const REOPEN_PAUSE: Duration = Duration::from_millis(200);

/// `Previous` restarts a track that is further in than this.
const RESTART_AFTER_MS: u64 = 3_000;

/// Reopen attempts made in a row, and when the next may run.
struct Reopen {
    attempts: usize,
    next_at: Instant,
}

impl Reopen {
    fn fresh() -> Self {
        Self {
            attempts: 0,
            next_at: Instant::now(),
        }
    }
}

/// What one look at the output decided.
enum Health {
    /// Up, or waiting for the pause before the next attempt.
    Unchanged,
    /// Reopened, or still dead and to be tried again.
    Retried,
    /// The last attempt failed: stop, with this reason.
    GaveUp(String),
}

/// Reopen a dead output at its rate, at most `REOPEN_ATTEMPTS` times in a
/// row, `REOPEN_PAUSE` apart. An output that stays up for a pause after
/// reopening starts the count over. Dropping the dead output's stream
/// also stops cpal's worker, which otherwise polls the lost device
/// forever.
fn check_output<D: Device>(device: &mut D, output: &mut D::Out, reopen: &mut Reopen) -> Health {
    let now = Instant::now();
    match (
        output.failed(),
        reopen.attempts < REOPEN_ATTEMPTS,
        now >= reopen.next_at,
    ) {
        (false, _, true) => {
            reopen.attempts = 0;
            Health::Unchanged
        }
        (true, true, true) => {
            let rate = output.sample_rate();
            reopen.attempts += 1;
            reopen.next_at = now + REOPEN_PAUSE;
            match device.open(Some(rate)) {
                Ok(fresh) => {
                    tracing::info!("reopened the output at {rate} Hz");
                    *output = fresh;
                    Health::Retried
                }
                Err(e) if reopen.attempts == REOPEN_ATTEMPTS => {
                    tracing::error!(
                        "giving up on the output after {REOPEN_ATTEMPTS} attempts: {e}"
                    );
                    Health::GaveUp(format!("Audio device lost: {e}"))
                }
                Err(e) => {
                    tracing::warn!(
                        "reopening the output failed ({}/{REOPEN_ATTEMPTS}): {e}",
                        reopen.attempts
                    );
                    Health::Retried
                }
            }
        }
        _ => Health::Unchanged,
    }
}

/// Bad seconds within `STARVED_WINDOW` before the engine sends
/// `Event::Starved`. A bad second is one with at least one dropout.
pub const STARVED_BAD_SECONDS: usize = 3;

/// How far back bad seconds count.
const STARVED_WINDOW: Duration = Duration::from_secs(10);

const BAD_SECOND: Duration = Duration::from_secs(1);

/// Decides when dropouts add up to stutter worth telling the user about.
///
/// Dropouts come in bursts: one stall of 100 ms is some twenty of them
/// at a 5 ms quantum and five at 21 ms. So the count alone says little.
/// What is counted is seconds that had any dropout. One stall is one bad
/// second however many callbacks it starved.
#[derive(Default)]
struct Starvation {
    /// The output's dropout count when last looked at.
    seen: u64,
    /// The bad seconds in the window: when each began, and its dropouts.
    bad: VecDeque<(Instant, u64)>,
}

impl Starvation {
    /// Take `total` as the new starting point. Dropouts up to it are not
    /// stutter: nothing was playing.
    fn rebase(&mut self, total: u64) {
        self.seen = total;
    }

    /// Look at the output's dropout count while a track plays. Returns
    /// the dropouts in the window once `STARVED_BAD_SECONDS` of its
    /// seconds were bad, and then starts the window over.
    fn observe(&mut self, total: u64, now: Instant) -> Option<u32> {
        // A reopened output counts from zero, so a lower total is a new
        // starting point.
        let fresh = total.saturating_sub(self.seen);
        self.seen = total;
        while let Some(&(began, _)) = self.bad.front()
            && now.duration_since(began) >= STARVED_WINDOW
        {
            self.bad.pop_front();
        }
        match self.bad.back_mut() {
            _ if fresh == 0 => {}
            Some((began, dropouts)) if now.duration_since(*began) < BAD_SECOND => {
                *dropouts += fresh
            }
            _ => self.bad.push_back((now, fresh)),
        }
        (self.bad.len() >= STARVED_BAD_SECONDS).then(|| {
            let recent = self
                .bad
                .drain(..)
                .map(|(_, dropouts)| dropouts)
                .sum::<u64>();
            u32::try_from(recent).unwrap_or(u32::MAX)
        })
    }
}

/// Why a track in the list could not start.
enum Skip {
    /// This track can't play. Send `TrackFailed` and try the next one.
    Track(String),
    /// The device could not be reopened. Send `FatalError` and stop.
    Fatal(AudioError),
}

/// Open `id` and make the output match its sample rate. A rate change
/// lets the buffer play out first, so the previous track isn't cut.
fn prepare<D: Device>(
    device: &mut D,
    output: &mut D::Out,
    library: &Library,
    id: TrackId,
) -> Result<ActiveTrack, Skip> {
    let track = library
        .get(id)
        .ok_or_else(|| Skip::Track("track not in library".into()))?;
    let at = open_track(track).map_err(Skip::Track)?;
    let supported = device
        .supported()
        .map_err(|e| Skip::Track(format!("device error: {e}")))?;
    let chosen = negotiate_config(&supported, at.sample_rate, SampleFormat::F32, 2)
        .map_err(|nmc| Skip::Track(nmc.to_string()))?;
    if chosen.rate_hz != output.sample_rate() {
        drain(output);
        *output = device.open(Some(chosen.rate_hz)).map_err(Skip::Fatal)?;
    }
    Ok(at)
}

/// Wait, up to a second, for a live output to play what it holds.
fn drain<O: Output>(output: &O) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while output.is_live()
        && !output.failed()
        && output.buffered_samples() > 0
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The play list and where the engine is in it.
#[derive(Default)]
struct Playing {
    tracks: Vec<TrackId>,
    current_index: usize,
}

impl Playing {
    /// The indices to try, in order, to move forward.
    fn after(&self) -> Vec<usize> {
        (self.current_index + 1..self.tracks.len()).collect()
    }

    /// The indices to try, in order, for `Previous`: the earlier ones,
    /// nearest first, unless restarting. Then this one and those after it.
    fn previous(&self, restart: bool) -> Vec<usize> {
        let here = self.current_index;
        (0..here)
            .rev()
            .filter(|_| !restart)
            .chain(here..self.tracks.len())
            .collect()
    }

    /// Replace everything around the current track.
    fn set_around(&mut self, before: Vec<TrackId>, after: Vec<TrackId>) {
        let current = self.tracks.get(self.current_index).copied();
        self.current_index = before.len();
        self.tracks = before.into_iter().chain(current).chain(after).collect();
    }
}

/// Try `indices` in order until a track starts. Sends `TrackFailed` for
/// each that can't and `PlaybackStarted` for the one that does.
/// `Ok(None)`: none did.
fn open_first<D: Device>(
    device: &mut D,
    output: &mut D::Out,
    library: &Library,
    playing: &mut Playing,
    indices: impl IntoIterator<Item = usize>,
    tx: &Sender<Event>,
) -> Result<Option<ActiveTrack>, AudioError> {
    indices
        .into_iter()
        .find_map(|index| {
            let id = *playing.tracks.get(index)?;
            match prepare(device, output, library, id) {
                Ok(track) => {
                    playing.current_index = index;
                    let _ = tx.send(Event::PlaybackStarted { track_id: id });
                    Some(Ok(track))
                }
                Err(Skip::Track(reason)) => {
                    let _ = tx.send(Event::TrackFailed {
                        track_id: id,
                        reason,
                    });
                    None
                }
                Err(Skip::Fatal(e)) => Some(Err(e)),
            }
        })
        .transpose()
}

/// Samples to keep buffered: about 250 ms at the output's rate.
fn refill_target<O: Output>(output: &O) -> usize {
    output.sample_rate() as usize * output.channels() as usize / 4
}

/// Runs the engine loop on `device`. Transport state is canonically the
/// pair (`active: Option<ActiveTrack>`, `paused: bool`) local to this loop:
///   Stopped  = active.is_none()
///   Playing  = active.is_some() && !paused
///   Paused   = active.is_some() && paused
/// There is deliberately no "Loaded" state — `Command::Play` loads and
/// starts atomically. The UI-facing summary of this state is
/// `ViewModel::{is_playing, is_paused}`, derived from emitted `Event`s.
///
/// `playing` holds the whole play list and the index of `active` in it, so
/// `Previous` can go back. When the active track finishes decoding, the
/// next one opens and fills the same buffer, so nothing is cut. `Play(id)`
/// is a list of one. A list looks its tracks up in the library it was sent
/// with, so it plays on after a swap.
pub fn run_with<D: Device>(
    mut device: D,
    mut library: Arc<Library>,
    rx: mpsc::Receiver<Command>,
    tx: Sender<Event>,
    position: Arc<AtomicU64>,
) {
    let mut output = match device.open(None) {
        Ok(output) => output,
        Err(e) => {
            let _ = tx.send(Event::FatalError(e.to_string()));
            return;
        }
    };

    let mut active: Option<ActiveTrack> = None;
    let mut playing = Playing::default();
    let mut list_library = library.clone();
    let mut paused = false;
    let mut last_position_emit = Instant::now();
    let mut reopen = Reopen::fresh();
    let mut starvation = Starvation::default();
    // Whether the last pass ended with a track playing from a filled
    // ring. Only then do new dropouts mean stutter.
    let mut watching = false;

    loop {
        let poll_timeout = if active.is_some() && !paused {
            Duration::from_millis(5)
        } else {
            Duration::from_millis(50)
        };
        let command = rx.recv_timeout(poll_timeout).map(|c| match c {
            Command::Play(id) => Command::PlayList {
                tracks: vec![id],
                start: 0,
            },
            other => other,
        });
        match command {
            Ok(Command::Shutdown) => break,
            Ok(Command::SetLibrary(lib)) => {
                // The current list plays on from `list_library`.
                library = lib;
            }
            Ok(Command::PlayList { tracks, start }) if start < tracks.len() => {
                // A device given up on gets a new set of attempts.
                reopen = Reopen::fresh();
                output.clear();
                position.store(0, Ordering::Relaxed);
                paused = false;
                list_library = library.clone();
                playing = Playing {
                    tracks,
                    current_index: start,
                };
                let indices = start..playing.tracks.len();
                active = match open_first(
                    &mut device,
                    &mut output,
                    &list_library,
                    &mut playing,
                    indices,
                    &tx,
                ) {
                    Ok(next) => next,
                    Err(e) => {
                        let _ = tx.send(Event::FatalError(e.to_string()));
                        return;
                    }
                };
            }
            // A start past the end, or `Play`, which became a list above.
            Ok(Command::PlayList { .. } | Command::Play(_)) => {}
            Ok(Command::SetList { before, after }) => {
                if active.is_some() {
                    playing.set_around(before, after);
                    list_library = library.clone();
                }
            }
            Ok(step @ (Command::Next | Command::Previous)) => {
                if let Some(track) = active.take() {
                    let indices = match step {
                        Command::Next => playing.after(),
                        _ => playing.previous(track.position_ms() > RESTART_AFTER_MS),
                    };
                    reopen = Reopen::fresh();
                    output.clear();
                    position.store(0, Ordering::Relaxed);
                    paused = false;
                    watching = false;
                    active = match open_first(
                        &mut device,
                        &mut output,
                        &list_library,
                        &mut playing,
                        indices,
                        &tx,
                    ) {
                        Ok(next) => next,
                        Err(e) => {
                            let _ = tx.send(Event::FatalError(e.to_string()));
                            return;
                        }
                    };
                    if active.is_none() {
                        let _ = tx.send(Event::PlaybackStopped);
                    }
                }
            }
            Ok(Command::Pause) => {
                if active.is_some() && !paused {
                    paused = true;
                    let _ = tx.send(Event::PlaybackPaused);
                }
            }
            Ok(Command::Resume) => {
                if active.is_some() && paused {
                    paused = false;
                    let _ = tx.send(Event::PlaybackResumed);
                }
            }
            Ok(Command::Stop) => {
                playing = Playing::default();
                if active.take().is_some() {
                    output.clear();
                    paused = false;
                    position.store(0, Ordering::Relaxed);
                    let _ = tx.send(Event::PlaybackStopped);
                }
            }
            Ok(Command::Seek(to)) => {
                seek_active(&mut active, &mut output, &position, to);
                // The buffer is empty now, which isn't stutter.
                watching = false;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Also while stopped or paused: dropping a dead stream stops
        // cpal's worker from spinning.
        if let Health::GaveUp(reason) = check_output(&mut device, &mut output, &mut reopen) {
            playing = Playing::default();
            paused = false;
            position.store(0, Ordering::Relaxed);
            if active.take().is_some() {
                let _ = tx.send(Event::FatalError(reason));
            }
        }

        if paused || output.failed() {
            watching = false;
            continue;
        }
        // Target is sized by the *device* rate — the ring is drained at the
        // rate the stream was opened with, not the file's rate.
        while let Some(at) = active.as_mut()
            && output.buffered_samples() < refill_target(&output)
        {
            let finished = match decode_one(at, &mut output) {
                DecodeStep::Wrote => continue,
                DecodeStep::EndOfStream => Event::TrackEnded { track_id: at.id },
                DecodeStep::Failed(reason) => Event::TrackFailed {
                    track_id: at.id,
                    reason,
                },
            };
            let _ = tx.send(finished);
            let indices = playing.after();
            active = match open_first(
                &mut device,
                &mut output,
                &list_library,
                &mut playing,
                indices,
                &tx,
            ) {
                Ok(next) => next,
                Err(e) => {
                    let _ = tx.send(Event::FatalError(e.to_string()));
                    return;
                }
            };
        }

        // Only now is it safe to let the device pull: the ring holds a
        // real buffer, so the first callback cannot drain it dry.
        if active.is_some() && !output.is_live() {
            output.start();
        }

        // A live stream with nothing to play runs dry: while paused,
        // after the last track, before a reopened output is filled. That
        // is not stutter, so the count starts from where it stands once
        // a track plays again.
        match (active.is_some(), watching) {
            (true, true) => {
                if let Some(recent) = starvation.observe(output.dropouts(), Instant::now()) {
                    tracing::warn!("playback is stuttering: {recent} dropouts");
                    let _ = tx.send(Event::Starved { recent });
                }
            }
            (true, false) => {
                starvation.rebase(output.dropouts());
                watching = true;
            }
            (false, _) => watching = false,
        }

        if let Some(at) = active.as_ref() {
            let ms = at.position_ms();
            position.store(ms, Ordering::Relaxed);
            if last_position_emit.elapsed() >= Duration::from_millis(200) {
                let _ = tx.send(Event::PositionUpdate { ms });
                last_position_emit = Instant::now();
            }
        }
    }
}

/// Records all commands received and echoes scripted events.
/// Used in tests to drive deterministic event sequences.
pub struct FakeEngine {
    pub scripted_events: Vec<Event>,
    pub received: Arc<Mutex<Vec<Command>>>,
}

impl AudioEngine for FakeEngine {
    fn run(
        self,
        _library: Arc<Library>,
        rx: mpsc::Receiver<Command>,
        tx: Sender<Event>,
        _position: Arc<AtomicU64>,
    ) {
        while let Ok(cmd) = rx.recv() {
            if let Ok(mut log) = self.received.lock() {
                log.push(cmd.clone());
            }
            if matches!(cmd, Command::Shutdown) {
                break;
            }
            for ev in self.scripted_events.iter() {
                tx.send(ev.clone()).ok();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bangrs_core::{Library, TrackId};

    #[test]
    fn fake_engine_forwards_scripted_events_on_play() {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(32);
        let (ev_tx, ev_rx) = crossbeam_channel::bounded(64);
        let position = Arc::new(AtomicU64::new(0));
        let lib = Arc::new(Library::new(vec![]));

        let engine = FakeEngine {
            scripted_events: vec![Event::PlaybackStarted {
                track_id: TrackId(1),
            }],
            received: Arc::new(Mutex::new(Vec::new())),
        };

        let h = std::thread::spawn(move || engine.run(lib, cmd_rx, ev_tx, position));
        cmd_tx.send(Command::Play(TrackId(1))).unwrap();
        cmd_tx.send(Command::Shutdown).unwrap();
        h.join().unwrap();

        let received: Vec<_> = ev_rx.try_iter().collect();
        assert!(received.contains(&Event::PlaybackStarted {
            track_id: TrackId(1)
        }));
    }

    fn secs(start: Instant, s: f32) -> Instant {
        start + Duration::from_secs_f32(s)
    }

    /// Feed `(seconds, total)` pairs to a fresh `Starvation`.
    fn observed(looks: &[(f32, u64)]) -> Vec<Option<u32>> {
        let start = Instant::now();
        let mut starvation = Starvation::default();
        looks
            .iter()
            .map(|&(at, total)| starvation.observe(total, secs(start, at)))
            .collect()
    }

    #[test]
    fn steady_playback_is_never_starved() {
        assert_eq!(observed(&[(0.0, 0), (5.0, 0), (30.0, 0)]), [None; 3]);
    }

    #[test]
    fn one_stall_is_one_bad_second_however_many_dropouts() {
        let looks = [(0.0, 0), (1.0, 20), (1.2, 45), (1.9, 60), (9.0, 60)];
        assert_eq!(observed(&looks), [None; 5]);
    }

    #[test]
    fn enough_bad_seconds_in_the_window_are_reported_with_their_dropouts() {
        let looks = [(0.0, 0), (1.0, 4), (3.0, 9), (6.0, 10)];
        assert_eq!(observed(&looks), [None, None, None, Some(10)]);
    }

    #[test]
    fn bad_seconds_older_than_the_window_are_forgotten() {
        let looks = [(0.0, 1), (5.0, 2), (11.0, 3), (16.0, 4)];
        assert_eq!(observed(&looks), [None; 4]);
    }

    #[test]
    fn a_report_starts_the_window_over() {
        let looks = [
            (0.0, 1),
            (2.0, 2),
            (4.0, 3),
            (4.5, 4),
            (6.0, 5),
            (8.0, 6),
            (9.5, 7),
        ];
        assert_eq!(
            observed(&looks),
            [None, None, Some(3), None, None, Some(3), None]
        );
    }

    #[test]
    fn dropouts_before_a_rebase_are_not_stutter() {
        let start = Instant::now();
        let mut starvation = Starvation::default();
        starvation.rebase(500);
        let seen: Vec<_> = [(0.0, 500), (2.0, 500), (4.0, 500)]
            .into_iter()
            .map(|(at, total)| starvation.observe(total, secs(start, at)))
            .collect();
        assert_eq!(seen, [None; 3]);
    }

    // A reopened output counts from zero again.
    #[test]
    fn a_lower_total_is_a_new_output_not_a_dropout() {
        let looks = [(0.0, 900), (2.0, 0), (4.0, 0), (6.0, 0)];
        assert_eq!(observed(&looks)[1..], [None; 3]);
        let looks = [(0.0, 0), (1.0, 900), (2.0, 0), (3.0, 2), (5.0, 3)];
        assert_eq!(observed(&looks)[4], Some(903));
    }

    #[test]
    fn fake_engine_records_set_library() {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(32);
        let (ev_tx, _ev_rx) = crossbeam_channel::bounded(64);
        let position = Arc::new(AtomicU64::new(0));
        let received = Arc::new(Mutex::new(Vec::new()));

        let engine = FakeEngine {
            scripted_events: vec![],
            received: received.clone(),
        };
        let a = Arc::new(Library::new(vec![]));
        let b = Arc::new(Library::new(vec![]));

        cmd_tx.send(Command::SetLibrary(a.clone())).unwrap();
        cmd_tx.send(Command::SetLibrary(b.clone())).unwrap();
        cmd_tx.send(Command::Shutdown).unwrap();
        engine.run(Arc::new(Library::new(vec![])), cmd_rx, ev_tx, position);

        let log = received.lock().unwrap();
        assert_eq!(
            log.len(),
            3,
            "expected exactly 3 recorded commands, got {log:?}"
        );
        assert_eq!(log[0], Command::SetLibrary(a));
        assert_eq!(log[1], Command::SetLibrary(b));
        assert_eq!(log[2], Command::Shutdown);
    }
}

use crate::command::Command;
use crate::error::AudioError;
use crate::negotiate::{ConfigRange, SampleFormat, negotiate_config};
use crate::output::{CpalOutput, Output, collect_supported_configs};
use bangrs_core::{Event, Library, Track, TrackId};
use crossbeam_channel::Sender;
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
use symphonia::core::formats::{FormatOptions, FormatReader};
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

pub struct CpalEngine;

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

enum DecodeStep {
    Wrote,
    EndOfStream,
    Failed(String),
}

fn decode_one(active: &mut ActiveTrack, output: &mut CpalOutput) -> DecodeStep {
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
    let out_channels = output.channels as usize;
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
    /// Runs the engine loop. Transport state is canonically the pair
    /// (`active: Option<ActiveTrack>`, `paused: bool`) local to this loop:
    ///   Stopped  = active.is_none()
    ///   Playing  = active.is_some() && !paused
    ///   Paused   = active.is_some() && paused
    /// There is deliberately no "Loaded" state — `Command::Play` loads and
    /// starts atomically. The UI-facing summary of this state is
    /// `ViewModel::{is_playing, is_paused}`, derived from emitted `Event`s.
    /// (A `Player` enum in bangrs-core once mirrored this; it was deleted as
    /// unused duplication — see git history if a richer core-level state
    /// machine is ever needed.)
    fn run(
        self,
        mut library: Arc<Library>,
        rx: mpsc::Receiver<Command>,
        tx: Sender<Event>,
        position: Arc<AtomicU64>,
    ) {
        let (mut output, mut _stream) = match CpalOutput::new() {
            Ok(pair) => pair,
            Err(e) => {
                let _ = tx.send(Event::FatalError(e.to_string()));
                return;
            }
        };
        let mut device_rate = output.sample_rate;

        let mut active: Option<ActiveTrack> = None;
        let mut paused = false;
        let mut last_position_emit = Instant::now();

        loop {
            let poll_timeout = if active.is_some() && !paused {
                Duration::from_millis(5)
            } else {
                Duration::from_millis(50)
            };
            match rx.recv_timeout(poll_timeout) {
                Ok(Command::Shutdown) => break,
                Ok(Command::SetLibrary(lib)) => {
                    // The active track keeps playing; only the lookup table changes.
                    library = lib;
                }
                Ok(Command::Play(id)) => {
                    output.clear();
                    position.store(0, Ordering::Relaxed);
                    match library.get(id) {
                        Some(track) => match open_track(track) {
                            Ok(mut at) => {
                                let supported = match collect_supported_configs() {
                                    Ok(s) => s,
                                    Err(e) => {
                                        let _ = tx.send(Event::TrackFailed {
                                            track_id: id,
                                            reason: format!("device error: {e}"),
                                        });
                                        active = None;
                                        continue;
                                    }
                                };
                                match negotiate_config(
                                    &supported,
                                    at.sample_rate,
                                    SampleFormat::F32,
                                    2,
                                ) {
                                    Err(nmc) => {
                                        let _ = tx.send(Event::TrackFailed {
                                            track_id: id,
                                            reason: nmc.to_string(),
                                        });
                                        active = None;
                                    }
                                    Ok(chosen) => {
                                        if chosen.rate_hz != device_rate {
                                            drop(_stream);
                                            drop(output);
                                            match CpalOutput::with_sample_rate(chosen.rate_hz) {
                                                Ok((new_output, new_stream)) => {
                                                    output = new_output;
                                                    _stream = new_stream;
                                                    device_rate = output.sample_rate;
                                                }
                                                Err(e) => {
                                                    let _ =
                                                        tx.send(Event::FatalError(e.to_string()));
                                                    return;
                                                }
                                            }
                                        }
                                        at.frames_played = 0;
                                        active = Some(at);
                                        paused = false;
                                        let _ = tx.send(Event::PlaybackStarted { track_id: id });
                                    }
                                }
                            }
                            Err(reason) => {
                                let _ = tx.send(Event::TrackFailed {
                                    track_id: id,
                                    reason,
                                });
                                active = None;
                            }
                        },
                        None => {
                            let _ = tx.send(Event::TrackFailed {
                                track_id: id,
                                reason: "track not in library".into(),
                            });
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
                    if active.take().is_some() {
                        output.clear();
                        paused = false;
                        position.store(0, Ordering::Relaxed);
                        let _ = tx.send(Event::PlaybackStopped);
                    }
                }
                Ok(Command::Seek(_)) => {
                    // TODO: symphonia seek — no-op for now.
                }
                Ok(Command::PlayList { .. } | Command::SetUpcoming(_)) => {
                    // green: handled by `run_with`
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            if let Some(at) = active.as_mut()
                && !paused
            {
                // Target is sized by the *device* rate — the ring is drained at
                // the rate the stream was opened with, not the file's rate.
                let target_buffered =
                    (output.sample_rate as usize) * (output.channels as usize) / 4; // ~250 ms
                while output.buffered_samples() < target_buffered {
                    match decode_one(at, &mut output) {
                        DecodeStep::Wrote => {}
                        DecodeStep::EndOfStream => {
                            let _ = tx.send(Event::TrackEnded { track_id: at.id });
                            active = None;
                            break;
                        }
                        DecodeStep::Failed(reason) => {
                            let _ = tx.send(Event::TrackFailed {
                                track_id: at.id,
                                reason,
                            });
                            active = None;
                            break;
                        }
                    }
                }

                // Only now is it safe to let the device pull: the ring holds a
                // real buffer, so the first callback cannot drain it dry.
                if active.is_some() && !output.is_live() {
                    output.start();
                }

                if let Some(at) = active.as_ref() {
                    let ms = at.frames_played.saturating_mul(1000) / at.sample_rate.max(1) as u64;
                    position.store(ms, Ordering::Relaxed);
                    if last_position_emit.elapsed() >= Duration::from_millis(200) {
                        let _ = tx.send(Event::PositionUpdate { ms });
                        last_position_emit = Instant::now();
                    }
                }
            }
        }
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
}

impl Device for CpalDevice {
    type Out = CpalOutput;
    fn open(&mut self, rate_hz: Option<u32>) -> Result<CpalOutput, AudioError> {
        self.stream = None;
        let (output, stream) = match rate_hz {
            Some(rate) => CpalOutput::with_sample_rate(rate),
            None => CpalOutput::new(),
        }?;
        self.stream = Some(stream);
        Ok(output)
    }
    fn supported(&self) -> Result<Vec<ConfigRange>, AudioError> {
        collect_supported_configs()
    }
}

/// Runs the engine loop on `device`, playing lists of tracks.
/// Stub: green moves `CpalEngine::run`'s loop here.
pub fn run_with<D: Device>(
    _device: D,
    _library: Arc<Library>,
    _rx: mpsc::Receiver<Command>,
    _tx: Sender<Event>,
    _position: Arc<AtomicU64>,
) {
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

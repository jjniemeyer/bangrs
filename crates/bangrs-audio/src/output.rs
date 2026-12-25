use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, Stream, SupportedBufferSize};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::error::AudioError;
use crate::negotiate::{ConfigRange, SampleFormat as NegFormat};

pub trait Output: Send {
    fn write(&mut self, samples: &[f32]);

    /// Samples currently buffered and not yet consumed by the device.
    fn buffered_samples(&self) -> usize;

    /// Drop all buffered samples and take the stream back out of the live
    /// state, so it cannot drain an empty ring.
    fn clear(&mut self);

    /// Bring the stream live. Called only once the ring holds enough samples
    /// to survive the first device callback. Idempotent.
    fn start(&mut self);

    /// Whether the device is currently pulling samples from the ring.
    fn is_live(&self) -> bool;

    /// The rate the stream was opened at, in Hz.
    fn sample_rate(&self) -> u32;

    /// Interleaved channels per frame.
    fn channels(&self) -> u16;

    /// Whether the stream has died and the device must be reopened.
    /// Errors the backend recovers from by itself, such as an underrun,
    /// don't count.
    fn failed(&self) -> bool;

    /// How often the device has run out of audio on this stream. It only
    /// goes up. A stream left live with nothing to play counts too, so
    /// the number means stutter only while a track is playing.
    fn dropouts(&self) -> u64;
}

/// What one stream error means for the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// The backend recovered by itself, as from an underrun. The stream
    /// plays on.
    Recovered,
    /// The stream has died, and this is its first fatal error. Logged.
    NewFailure,
    /// The stream had already died. Not logged again.
    KnownFailure,
}

/// What one stream's callbacks have seen. The output shares it with them,
/// and hands it to whoever wants to watch the stream (`CpalOutput::health`).
#[derive(Debug, Default)]
pub struct StreamHealth {
    /// Set once the stream has died (see `note_error`). The engine then
    /// reopens the device.
    failed: AtomicBool,
    /// Underruns the backend reported: the device ran dry because a
    /// callback came late. cpal recovers from each by itself.
    xruns: AtomicU64,
    /// Callbacks that could not be filled entirely from the ring — a
    /// starvation *window*, not a sample count. At ~5 ms quanta one
    /// ~100 ms starvation counts ~20 callbacks. A stream left live with
    /// nothing to play (paused, or after the last track) counts too.
    short_reads: AtomicU64,
}

impl StreamHealth {
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    pub fn short_reads(&self) -> u64 {
        self.short_reads.load(Ordering::Relaxed)
    }

    /// Underruns and short reads together: every time the device ran out
    /// of audio, whichever side was late.
    pub fn dropouts(&self) -> u64 {
        self.xruns() + self.short_reads()
    }
}

/// Sort one stream error by `kind`: count an underrun, and mark the
/// stream failed if it has died. Called from the device's error callback.
pub fn note_error(kind: cpal::ErrorKind, health: &StreamHealth) -> Severity {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    match kind {
        // cpal re-prepares after an xrun by itself.
        Xrun => {
            health.xruns.fetch_add(1, Ordering::Relaxed);
            Severity::Recovered
        }
        // cpal reroutes on a device change by itself; a refused real-time
        // priority only means more risk of glitches.
        RealtimeDenied | DeviceChanged => Severity::Recovered,
        _ => match health.failed.swap(true, Ordering::AcqRel) {
            false => Severity::NewFailure,
            true => Severity::KnownFailure,
        },
    }
}

/// Ring capacity in samples. Sized so the engine's refill target
/// (`device_rate * channels / 4`, i.e. ~250 ms) always fits with headroom:
/// at 192 kHz stereo the target is 96 000 samples, so 1 << 17 = 131 072
/// leaves ~36 % slack. Fixed at construction — an SPSC ring never reallocates,
/// which is precisely the 192 kHz realloc-under-the-lock bug this replaces.
/// Must stay strictly greater than the refill target.
const RING_CAPACITY: usize = 1 << 17;

/// The longest `clear()` waits for the device callback to carry out a
/// discard. Callbacks come every 5 to 45 ms; past this the stream has
/// stalled and waiting longer won't help.
const DISCARD_WAIT: Duration = Duration::from_millis(250);

/// The device period to ask for at 48 kHz, in frames: about 21 ms.
const PERIOD_AT_48K: u64 = 1024;

/// The period to open a stream at `rate_hz` with: about 21 ms, kept
/// within what the device supports.
///
/// cpal makes the device buffer two periods. Left to its default, the
/// PipeWire ALSA device picks a period of about 5 ms at 192 kHz and 10 ms
/// at 48 kHz, whatever PipeWire's own cycle is. PipeWire takes a whole
/// cycle at a time, 21 ms at its usual quantum of 1024, so the 10 ms
/// buffer at 192 kHz underran a few times a minute. Two periods of 21 ms
/// hold a cycle of up to 43 ms.
pub fn period_for(rate_hz: u32, supported: &SupportedBufferSize) -> BufferSize {
    let wanted = u64::from(rate_hz) * PERIOD_AT_48K / 48_000;
    match *supported {
        SupportedBufferSize::Range { min, max } if min <= max => {
            BufferSize::Fixed(u32::try_from(wanted).unwrap_or(max).clamp(min, max))
        }
        _ => BufferSize::Default,
    }
}

/// The volume, shared by the window and the sound card callback.
#[derive(Debug, Clone)]
pub struct Volume(Arc<AtomicU32>);

impl Default for Volume {
    fn default() -> Self {
        Self(Arc::new(AtomicU32::new(1.0f32.to_bits())))
    }
}

impl Volume {
    /// `level` is the slider, from 0 to 1.
    pub fn set(&self, level: f32) {
        let gain = level.clamp(0.0, 1.0).powi(3);
        self.0.store(gain.to_bits(), Ordering::Relaxed);
    }

    /// What samples are multiplied by.
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
}

pub struct CpalOutput {
    /// Engine-thread half of the SPSC ring. The consumer half lives inside the
    /// device callback closure; there is no shared cell and therefore no lock.
    producer: Producer<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    /// Shared with the device callback. While false the callback writes silence
    /// instead of draining, so a not-yet-prefilled ring can never underrun.
    /// `cpal::Stream` is `!Send`, so liveness is signalled by this flag rather
    /// than by holding the stream here (`Output` must stay `Send`).
    live: Arc<AtomicBool>,
    /// Set by `clear()`, serviced by the next device callback. Only the consumer
    /// half can reclaim slots, and the consumer lives in the callback — so a
    /// producer-side `clear()` cannot drain the ring itself. It waits for
    /// the callback instead.
    discard: Arc<AtomicBool>,
    /// Shared with both device callbacks: failure, underruns, short reads.
    health: Arc<StreamHealth>,
}

impl CpalOutput {
    /// Open the default output device, at `rate_hz` or its own default.
    /// The caller must keep the `Stream` alive while it plays. It lives on
    /// the audio thread and is not `Send`.
    pub fn new(rate_hz: Option<u32>, volume: &Volume) -> Result<(Self, Stream), AudioError> {
        Self::open(rate_hz, None, volume)
    }

    /// `format_override` picks the sample format the stream is built
    /// with, in place of the device default. Only the hardware tests use
    /// it: a PipeWire device defaults to F32, so the I16 and U16
    /// callbacks would otherwise never meet a real device.
    fn open(
        rate_override_hz: Option<u32>,
        format_override: Option<SampleFormat>,
        volume: &Volume,
    ) -> Result<(Self, Stream), AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Output("no default output device".into()))?;
        let supported = device
            .default_output_config()
            .map_err(|e| AudioError::Output(e.to_string()))?;
        let sample_format = format_override.unwrap_or(supported.sample_format());
        if !matches!(
            sample_format,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
        ) {
            return Err(AudioError::UnsupportedFormat(format!(
                "sample format {sample_format:?}"
            )));
        }
        let period = *supported.buffer_size();
        let mut config: cpal::StreamConfig = supported.into();
        if let Some(rate) = rate_override_hz {
            config.sample_rate = rate;
        }
        let sized = cpal::StreamConfig {
            buffer_size: period_for(config.sample_rate, &period),
            ..config
        };

        // A device may refuse the period it said it supports. Its own
        // default is better than no sound.
        let (output, stream) = Self::build(&device, sized, sample_format, volume)
            .or_else(|e| match sized.buffer_size {
                BufferSize::Default => Err(e),
                asked => {
                    tracing::warn!("no stream with {asked:?}, using the device default: {e}");
                    Self::build(&device, config, sample_format, volume)
                }
            })
            .map_err(|e| AudioError::Output(e.to_string()))?;

        // The stream runs from here, but `live` is still false: the callback
        // writes silence rather than draining, so the engine can prefill the
        // ring before any real audio is pulled. `start()` flips it.
        // Do NOT defer `play()` to `start()`: `clear()` relies on callbacks
        // firing while not live to service the `discard` flag.
        stream
            .play()
            .map_err(|e| AudioError::Output(e.to_string()))?;

        Ok((output, stream))
    }

    /// Build one stream on `device` with its own ring.
    fn build(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        sample_format: SampleFormat,
        volume: &Volume,
    ) -> Result<(Self, Stream), cpal::Error> {
        // `Consumer` is not `Clone`: it moves into whichever match arm is
        // taken.
        let (output, mut consumer) = Self::ring(config.sample_rate, config.channels);
        let (live, discard, health) = (
            output.live.clone(),
            output.discard.clone(),
            output.health.clone(),
        );
        // A dead stream can report an error on every poll, thousands a
        // second: log only its first.
        let err_fn = {
            let health = health.clone();
            move |e: cpal::Error| match note_error(e.kind(), &health) {
                Severity::Recovered => tracing::warn!("cpal stream error: {e}"),
                Severity::NewFailure => {
                    tracing::error!("cpal stream failed, reopening the device: {e}")
                }
                Severity::KnownFailure => {}
            }
        };

        let volume = volume.clone();
        // At the current level, so a reopened device doesn't fade in.
        let mut fader = Fader { now: volume.gain() };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    drain_into(&mut consumer, &live, &discard, &health.short_reads, data);
                    fader.apply(data, volume.gain());
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    drain_into_convert(
                        &mut consumer,
                        &live,
                        &discard,
                        &health.short_reads,
                        data,
                        faded(&mut fader, volume.gain(), f32_to_i16),
                    )
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    drain_into_convert(
                        &mut consumer,
                        &live,
                        &discard,
                        &health.short_reads,
                        data,
                        faded(&mut fader, volume.gain(), f32_to_u16),
                    )
                },
                err_fn,
                None,
            ),
            other => {
                return Err(cpal::Error::with_message(
                    cpal::ErrorKind::UnsupportedConfig,
                    format!("sample format {other:?}"),
                ));
            }
        }?;
        Ok((output, stream))
    }

    /// An output and the consumer half of its ring, with no device behind
    /// them. `open` moves the consumer into the device callback.
    fn ring(sample_rate: u32, channels: u16) -> (Self, Consumer<f32>) {
        let (producer, consumer) = RingBuffer::<f32>::new(RING_CAPACITY);
        let output = Self {
            producer,
            sample_rate,
            channels,
            live: Arc::new(AtomicBool::new(false)),
            discard: Arc::new(AtomicBool::new(false)),
            health: Arc::new(StreamHealth::default()),
        };
        (output, consumer)
    }

    /// This stream's failure flag and dropout counters. They stay
    /// readable after the output is replaced.
    pub fn health(&self) -> Arc<StreamHealth> {
        self.health.clone()
    }
}

/// Query the default output device's supported configs and translate them to
/// `ConfigRange`. Sample formats outside `SampleFormat::{I16, F32}` are dropped.
pub fn collect_supported_configs() -> Result<Vec<ConfigRange>, AudioError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| AudioError::Output("no default output device".into()))?;
    let ranges = device
        .supported_output_configs()
        .map_err(|e| AudioError::Output(e.to_string()))?;
    let collected = ranges
        .filter_map(|range| {
            let fmt = match range.sample_format() {
                SampleFormat::I16 => Some(NegFormat::I16),
                SampleFormat::F32 => Some(NegFormat::F32),
                _ => None,
            }?;
            Some(ConfigRange {
                channels: range.channels(),
                sample_format: fmt,
                min_rate_hz: range.min_sample_rate(),
                max_rate_hz: range.max_sample_rate(),
            })
        })
        .collect();
    Ok(collected)
}

/// Reclaim every occupied slot without delivering it. Bounded by
/// `RING_CAPACITY`; happens only on Play/Stop, never in steady state.
fn service_discard(consumer: &mut Consumer<f32>, discard: &AtomicBool) {
    if discard.load(Ordering::Acquire) {
        let n = consumer.slots();
        if n > 0
            && let Ok(chunk) = consumer.read_chunk(n)
        {
            chunk.commit_all();
        }
        // Only now: `clear()` waits for this flag, and must not return
        // while the old samples are still in the ring.
        discard.store(false, Ordering::Release);
    }
}

// Discard must be serviced BEFORE the liveness check: `clear()` sets
// `live = false`, so an early return would skip reclamation entirely.
fn drain_into(
    consumer: &mut Consumer<f32>,
    live: &AtomicBool,
    discard: &AtomicBool,
    short_reads: &AtomicU64,
    out: &mut [f32],
) {
    service_discard(consumer, discard);
    if !live.load(Ordering::Acquire) {
        out.fill(0.0);
        return;
    }
    let (_filled, remainder) = consumer.pop_partial_slice(out);
    if !remainder.is_empty() {
        // Starved: fewer samples available than the device asked for.
        remainder.fill(0.0);
        short_reads.fetch_add(1, Ordering::Relaxed);
    }
}

fn drain_into_convert<T: Copy>(
    consumer: &mut Consumer<f32>,
    live: &AtomicBool,
    discard: &AtomicBool,
    short_reads: &AtomicU64,
    out: &mut [T],
    mut conv: impl FnMut(f32) -> T,
) {
    service_discard(consumer, discard);
    if !live.load(Ordering::Acquire) {
        out.fill(conv(0.0));
        return;
    }
    // The ring holds f32; pop through a fixed stack scratch so the realtime
    // path never allocates.
    let mut scratch = [0.0f32; 4096];
    let mut written = 0;
    let mut starved = false;
    while written < out.len() {
        let want = (out.len() - written).min(scratch.len());
        let (filled, remainder) = consumer.pop_partial_slice(&mut scratch[..want]);
        let n = filled.len();
        for (dst, &src) in out[written..written + n].iter_mut().zip(filled.iter()) {
            *dst = conv(src);
        }
        written += n;
        if !remainder.is_empty() {
            starved = true;
            // DELIBERATE: the ring is dry; further passes would also come up
            // short. Do NOT make this `continue`.
            break;
        }
    }
    if written < out.len() {
        out[written..].fill(conv(0.0));
    }
    if starved {
        short_reads.fetch_add(1, Ordering::Relaxed);
    }
}

/// Moves to a new gain a little per sample, so a change doesn't click.
struct Fader {
    now: f32,
}

/// How far each sample moves toward a new gain. Most of a change is over
/// in about 15 ms at 48 kHz stereo.
const FADE: f32 = 0.002;

impl Fader {
    fn next(&mut self, sample: f32, target: f32) -> f32 {
        let left = target - self.now;
        self.now = match left.abs() < 1e-4 {
            true => target,
            false => self.now + left * FADE,
        };
        sample * self.now
    }

    /// Fade a whole buffer, for a device that takes `f32`.
    fn apply(&mut self, data: &mut [f32], target: f32) {
        data.iter_mut().for_each(|s| *s = self.next(*s, target));
    }
}

/// `conv`, with the fader applied first.
fn faded<T>(fader: &mut Fader, target: f32, conv: fn(f32) -> T) -> impl FnMut(f32) -> T {
    move |s| conv(fader.next(s, target))
}

fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

fn f32_to_u16(s: f32) -> u16 {
    ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16
}

impl Output for CpalOutput {
    fn write(&mut self, samples: &[f32]) {
        // Bulk copy; no lock, no realloc.
        let (_written, remainder) = self.producer.push_partial_slice(samples);
        debug_assert!(
            remainder.is_empty(),
            "ring overflow ({} samples dropped). Either RING_CAPACITY ({RING_CAPACITY}) \
             is below the refill target, or a `discard` was set and the device callback \
             has not run since — check whether the stream is still pumping before \
             adjusting capacity.",
            remainder.len()
        );
    }

    fn buffered_samples(&self) -> usize {
        // Producer-side view: capacity minus free slots. Must stay cheap — it is
        // in the refill loop's `while` condition. `clear()` waits for the
        // callback to empty the ring, so this is exact afterwards, unless
        // the stream stalled and the wait ran out.
        RING_CAPACITY - self.producer.slots()
    }

    fn clear(&mut self) {
        // Go quiet first, so the callback cannot observe a half-emptied ring.
        self.live.store(false, Ordering::Release);
        if self.producer.slots() == RING_CAPACITY {
            return;
        }
        // Ask the consumer (the only half that can reclaim slots) to discard
        // everything on its next callback.
        self.discard.store(true, Ordering::Release);
        // Then wait for that callback. The engine prefills right after this
        // returns, and a discard still pending would take the prefill too:
        // the track would lose its start and the stream would go live on an
        // empty ring. This is the engine thread, so a wait of one device
        // period is fine. A dead stream has no callbacks to wait for.
        let deadline = Instant::now() + DISCARD_WAIT;
        while self.discard.load(Ordering::Acquire)
            && !self.health.failed()
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn start(&mut self) {
        self.live.store(true, Ordering::Release);
    }

    fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn failed(&self) -> bool {
        self.health.failed()
    }

    fn dropouts(&self) -> u64 {
        self.health.dropouts()
    }
}

#[derive(Default)]
pub struct FakeOutput {
    pub buffers: Vec<Vec<f32>>,
    pub start_count: usize,
    live: bool,
}

impl Output for FakeOutput {
    fn write(&mut self, samples: &[f32]) {
        self.buffers.push(samples.to_vec());
    }

    fn buffered_samples(&self) -> usize {
        self.buffers.iter().map(Vec::len).sum()
    }

    fn clear(&mut self) {
        self.live = false;
        self.buffers.clear();
    }

    fn start(&mut self) {
        if !self.live {
            self.live = true;
            self.start_count += 1;
        }
    }

    fn is_live(&self) -> bool {
        self.live
    }

    /// `FakeOutput` reports 48 kHz stereo.
    fn sample_rate(&self) -> u32 {
        48_000
    }

    fn channels(&self) -> u16 {
        2
    }

    /// `FakeOutput` never fails.
    fn failed(&self) -> bool {
        false
    }

    /// `FakeOutput` never runs dry.
    fn dropouts(&self) -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_output_records_writes() {
        let mut out = FakeOutput::default();
        out.write(&[0.1, 0.2, 0.3]);
        out.write(&[0.4]);
        assert_eq!(out.buffers.len(), 2);
        assert_eq!(out.buffers[0], vec![0.1, 0.2, 0.3]);
        assert_eq!(out.buffers[1], vec![0.4]);
    }

    struct Rig {
        producer: Producer<f32>,
        consumer: Consumer<f32>,
        live: AtomicBool,
        discard: AtomicBool,
        short_reads: AtomicU64,
    }

    impl Rig {
        fn new() -> Self {
            let (producer, consumer) = RingBuffer::<f32>::new(RING_CAPACITY);
            Self {
                producer,
                consumer,
                live: AtomicBool::new(true),
                discard: AtomicBool::new(false),
                short_reads: AtomicU64::new(0),
            }
        }

        fn push(&mut self, samples: &[f32]) {
            let (_, rest) = self.producer.push_partial_slice(samples);
            assert!(rest.is_empty());
        }

        fn drain(&mut self, out: &mut [f32]) {
            drain_into(
                &mut self.consumer,
                &self.live,
                &self.discard,
                &self.short_reads,
                out,
            );
        }

        fn short_reads(&self) -> u64 {
            self.short_reads.load(Ordering::Relaxed)
        }

        fn occupied(&self) -> usize {
            RING_CAPACITY - self.producer.slots()
        }
    }

    fn ramp(n: usize) -> Vec<f32> {
        (1..=n).map(|i| i as f32 / 1000.0).collect()
    }

    #[test]
    fn drain_into_fills_from_ring() {
        let mut rig = Rig::new();
        let data = ramp(8);
        rig.push(&data);
        let mut out = [0.0f32; 4];
        rig.drain(&mut out);
        assert_eq!(out, data[..4]);
        assert_eq!(rig.short_reads(), 0);
    }

    #[test]
    fn drain_into_zero_fills_and_counts_short_read() {
        let mut rig = Rig::new();
        let data = ramp(2);
        rig.push(&data);
        let mut out = [9.0f32; 4];
        rig.drain(&mut out);
        assert_eq!(out, [data[0], data[1], 0.0, 0.0]);
        assert_eq!(rig.short_reads(), 1);
    }

    #[test]
    fn drain_into_counts_one_per_starved_callback_not_per_sample() {
        let mut rig = Rig::new();
        let mut out = [9.0f32; 100];
        rig.drain(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        assert_eq!(rig.short_reads(), 1);
    }

    #[test]
    fn drain_into_writes_silence_when_not_live() {
        let mut rig = Rig::new();
        rig.push(&ramp(10));
        rig.live.store(false, Ordering::Release);
        let before = rig.consumer.slots();
        let mut out = [9.0f32; 4];
        rig.drain(&mut out);
        assert_eq!(out, [0.0; 4]);
        assert_eq!(rig.consumer.slots(), before, "nothing may be drained");
        assert_eq!(rig.short_reads(), 0);
    }

    // Paired with the test above: same `live = false`, differs only in
    // `discard`. The 4-sample `out` against 100 buffered samples is what makes
    // this meaningful — an ordinary drain frees at most 4. Do not enlarge it.
    #[test]
    fn discard_reclaims_all_occupied_slots_without_delivering() {
        let mut rig = Rig::new();
        rig.push(&ramp(100));
        rig.live.store(false, Ordering::Release);
        rig.discard.store(true, Ordering::Release);
        let mut out = [9.0f32; 4];
        rig.drain(&mut out);
        assert_eq!(out, [0.0; 4]);
        assert_eq!(rig.consumer.slots(), 0);
        assert_eq!(rig.occupied(), 0);
    }

    #[test]
    fn discard_is_cleared_after_one_callback() {
        let mut rig = Rig::new();
        rig.push(&ramp(10));
        rig.live.store(false, Ordering::Release);
        rig.discard.store(true, Ordering::Release);
        let mut out = [0.0f32; 4];
        rig.drain(&mut out);
        rig.drain(&mut out);
        assert!(!rig.discard.load(Ordering::Acquire));

        let second = [0.5f32, 0.25, -0.25, -0.5];
        rig.push(&second);
        rig.drain(&mut out); // still not live: must not discard again
        assert_eq!(rig.occupied(), 4);
        rig.live.store(true, Ordering::Release);
        rig.drain(&mut out);
        assert_eq!(out, second);
    }

    #[test]
    fn drain_into_convert_matches_f32_path() {
        let mut rig = Rig::new();
        rig.push(&[1.0, -1.0]);
        let mut out = [7i16; 4];
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut out,
            f32_to_i16,
        );
        assert_eq!(out, [i16::MAX, -i16::MAX, 0, 0]);
        assert_eq!(rig.short_reads(), 1);

        rig.push(&[0.5; 4]);
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut out,
            f32_to_i16,
        );
        assert_eq!(out, [f32_to_i16(0.5); 4]);
        assert_eq!(rig.short_reads(), 1, "a full read must not count");
    }

    fn drain_i16(rig: &mut Rig, out: &mut [i16]) {
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            out,
            f32_to_i16,
        );
    }

    // 5000 samples need two passes through the 4096-sample scratch.
    #[test]
    fn drain_into_convert_fills_a_buffer_larger_than_its_scratch() {
        let mut rig = Rig::new();
        let data: Vec<f32> = (0..5000).map(|i| i as f32 / 5000.0).collect();
        rig.push(&data);
        let mut out = vec![7i16; 5000];
        drain_i16(&mut rig, &mut out);
        let want: Vec<i16> = data.iter().map(|&s| f32_to_i16(s)).collect();
        assert_eq!(out, want);
        assert_eq!(rig.short_reads(), 0);
        assert_eq!(rig.occupied(), 0);
    }

    #[test]
    fn drain_into_convert_starved_in_its_second_pass_counts_one_short_read() {
        let mut rig = Rig::new();
        let data: Vec<f32> = (0..4500).map(|i| i as f32 / 5000.0).collect();
        rig.push(&data);
        let mut out = vec![7i16; 5000];
        drain_i16(&mut rig, &mut out);
        let want: Vec<i16> = data.iter().map(|&s| f32_to_i16(s)).collect();
        assert_eq!(out[..4500], want[..]);
        assert!(out[4500..].iter().all(|&s| s == 0), "the tail is silence");
        assert_eq!(rig.short_reads(), 1);
    }

    // Silence on an unsigned device is the midpoint, not 0.
    #[test]
    fn u16_silence_is_the_midpoint() {
        assert_eq!(f32_to_u16(0.0), 32767);
        assert_eq!(f32_to_u16(-1.0), 0);
        assert_eq!(f32_to_u16(1.0), u16::MAX);
    }

    #[test]
    fn drain_into_convert_pads_u16_with_midpoint_silence() {
        let mut rig = Rig::new();
        rig.push(&[1.0, -1.0]);
        let mut out = [7u16; 4];
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut out,
            f32_to_u16,
        );
        assert_eq!(out, [u16::MAX, 0, 32767, 32767]);

        rig.live.store(false, Ordering::Release);
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut out,
            f32_to_u16,
        );
        assert_eq!(out, [32767; 4], "a stream that isn't live plays silence");
    }

    #[test]
    fn buffered_samples_tracks_writes_and_drains() {
        let (mut output, mut consumer) = CpalOutput::ring(48_000, 2);
        output.write(&[0.1; 3]);
        output.write(&[0.2; 2]);
        assert_eq!(output.buffered_samples(), 5);

        output.start();
        let mut out = [0.0f32; 4];
        drain_into(
            &mut consumer,
            &output.live,
            &output.discard,
            &output.health.short_reads,
            &mut out,
        );
        assert_eq!(output.buffered_samples(), 1);
        assert_eq!(output.health().short_reads(), 0);
    }

    /// Stand in for the device: call the data callback every millisecond
    /// until `stop` is set.
    fn pump(
        mut consumer: Consumer<f32>,
        output: &CpalOutput,
        stop: Arc<AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        let (live, discard, health) = (
            output.live.clone(),
            output.discard.clone(),
            output.health.clone(),
        );
        std::thread::spawn(move || {
            let mut out = [0.0f32; 64];
            while !stop.load(Ordering::Acquire) {
                drain_into(
                    &mut consumer,
                    &live,
                    &discard,
                    &health.short_reads,
                    &mut out,
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    }

    // The engine prefills right after `clear`. A discard still pending
    // then would throw the start of the new track away.
    #[test]
    fn clear_leaves_no_discard_pending_for_what_is_written_next() {
        let (mut output, consumer) = CpalOutput::ring(48_000, 2);
        output.write(&[0.1; 100_000]);
        let stop = Arc::new(AtomicBool::new(false));
        let device = pump(consumer, &output, stop.clone());

        output.clear();
        let pending = output.discard.load(Ordering::Acquire);
        let buffered = output.buffered_samples();
        stop.store(true, Ordering::Release);
        device.join().unwrap();
        assert!(
            !pending,
            "the discard was still pending when clear returned"
        );
        assert_eq!(buffered, 0);
    }

    // Nothing to discard, and no callback to wait for.
    #[test]
    fn clear_on_an_empty_ring_asks_for_no_discard() {
        let (mut output, _consumer) = CpalOutput::ring(48_000, 2);
        output.start();
        output.clear();
        assert!(!output.is_live());
        assert!(!output.discard.load(Ordering::Acquire));
    }

    // No callback runs here until `clear` has given up waiting for one.
    #[test]
    fn clear_empties_the_ring_at_the_next_callback() {
        let (mut output, mut consumer) = CpalOutput::ring(48_000, 2);
        output.write(&[0.1; 100]);
        output.start();
        output.clear();
        assert!(!output.is_live());
        let mut out = [9.0f32; 4];
        drain_into(
            &mut consumer,
            &output.live,
            &output.discard,
            &output.health.short_reads,
            &mut out,
        );
        assert_eq!(out, [0.0; 4]);
        assert_eq!(output.buffered_samples(), 0);
        assert_eq!(output.health().short_reads(), 0);
    }

    /// Play a quarter second of a quiet 300 Hz tone through the default
    /// device in `format`, and check that the device took all of it.
    fn plays_on_the_default_device(format: SampleFormat) {
        let (mut output, _stream) = match CpalOutput::open(None, Some(format), &Volume::default()) {
            Ok(opened) => opened,
            Err(e) => {
                eprintln!("skipped: the default device won't open as {format:?}: {e}");
                return;
            }
        };
        let (rate, channels) = (output.sample_rate as usize, output.channels as usize);
        let tone: Vec<f32> = (0..rate / 4)
            .flat_map(|i| {
                let s = (i as f32 * 300.0 * std::f32::consts::TAU / rate as f32).sin() * 0.05;
                std::iter::repeat_n(s, channels)
            })
            .collect();
        output.write(&tone);
        output.start();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while output.buffered_samples() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(output.buffered_samples(), 0, "the device stopped pulling");
        assert!(!output.failed(), "the stream died");
    }

    // Run with: cargo test -p bangrs-audio --lib -- --ignored on_hardware
    #[test]
    #[ignore = "needs a sound card"]
    fn i16_stream_plays_on_hardware() {
        plays_on_the_default_device(SampleFormat::I16);
    }

    #[test]
    #[ignore = "needs a sound card"]
    fn u16_stream_plays_on_hardware() {
        plays_on_the_default_device(SampleFormat::U16);
    }

    #[test]
    #[ignore = "needs a sound card"]
    fn f32_stream_plays_on_hardware() {
        plays_on_the_default_device(SampleFormat::F32);
    }

    #[test]
    fn errors_the_backend_recovers_from_leave_the_stream_alive() {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        let health = StreamHealth::default();
        [Xrun, RealtimeDenied, DeviceChanged]
            .into_iter()
            .for_each(|kind| {
                assert_eq!(note_error(kind, &health), Severity::Recovered, "{kind:?}")
            });
        assert!(!health.failed());
    }

    #[test]
    fn the_period_is_about_21_ms_at_every_rate() {
        let any = SupportedBufferSize::Range {
            min: 16,
            max: 262_144,
        };
        let periods = [44_100, 48_000, 96_000, 192_000].map(|rate| period_for(rate, &any));
        assert_eq!(
            periods,
            [940, 1024, 2048, 4096].map(BufferSize::Fixed),
            "1024 frames at 48 kHz, scaled with the rate"
        );
    }

    #[test]
    fn the_period_stays_within_what_the_device_supports() {
        let narrow = SupportedBufferSize::Range {
            min: 256,
            max: 2048,
        };
        assert_eq!(period_for(192_000, &narrow), BufferSize::Fixed(2048));
        assert_eq!(period_for(8_000, &narrow), BufferSize::Fixed(256));
    }

    #[test]
    fn a_device_that_names_no_range_keeps_its_default_period() {
        assert_eq!(
            period_for(48_000, &SupportedBufferSize::Unknown),
            BufferSize::Default
        );
    }

    #[test]
    fn only_underruns_are_counted_as_xruns() {
        use cpal::ErrorKind::{BackendError, DeviceChanged, RealtimeDenied, Xrun};
        let health = StreamHealth::default();
        [Xrun, RealtimeDenied, Xrun, DeviceChanged, BackendError]
            .into_iter()
            .for_each(|kind| {
                note_error(kind, &health);
            });
        assert_eq!(health.xruns(), 2);
    }

    #[test]
    fn other_errors_mark_the_stream_failed() {
        use cpal::ErrorKind::{BackendError, DeviceNotAvailable, StreamInvalidated};
        [DeviceNotAvailable, BackendError, StreamInvalidated]
            .into_iter()
            .for_each(|kind| {
                let health = StreamHealth::default();
                assert_eq!(note_error(kind, &health), Severity::NewFailure, "{kind:?}");
                assert!(health.failed(), "{kind:?}");
            });
    }

    #[test]
    fn a_failed_stream_reports_its_failure_once() {
        let health = StreamHealth::default();
        let kinds = [
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::BackendError,
        ];
        let seen: Vec<_> = kinds.into_iter().map(|k| note_error(k, &health)).collect();
        assert_eq!(
            seen,
            [
                Severity::NewFailure,
                Severity::KnownFailure,
                Severity::KnownFailure
            ]
        );
    }

    #[test]
    fn an_underrun_after_a_failure_is_still_recovered() {
        let health = StreamHealth::default();
        note_error(cpal::ErrorKind::DeviceNotAvailable, &health);
        assert_eq!(
            note_error(cpal::ErrorKind::Xrun, &health),
            Severity::Recovered
        );
        assert!(health.failed(), "an underrun doesn't revive a dead stream");
    }

    // ----- volume -----

    #[test]
    fn full_volume_leaves_samples_unchanged() {
        let mut fader = Fader { now: 1.0 };
        let mut data = ramp(8);
        fader.apply(&mut data, Volume::default().gain());
        assert_eq!(data, ramp(8));
    }

    #[test]
    fn a_new_level_fades_in() {
        let mut fader = Fader { now: 1.0 };
        let mut data = [1.0f32; 10_000];
        fader.apply(&mut data, 0.5);
        assert!(data[0] > 0.99, "no jump at the start: {}", data[0]);
        assert!(data.windows(2).all(|w| w[1] <= w[0]));
        assert_eq!(data[9_999], 0.5);
    }

    #[test]
    fn half_way_is_an_eighth() {
        let volume = Volume::default();
        let gains = [0.0, 0.5, 1.0, 7.0].map(|level| {
            volume.set(level);
            volume.gain()
        });
        assert_eq!(gains, [0.0, 0.125, 1.0, 1.0]);
    }

    #[test]
    fn zero_ends_in_silence() {
        let mut fader = Fader { now: 1.0 };
        let mut data = [1.0f32; 10_000];
        fader.apply(&mut data, 0.0);
        assert_eq!(data[9_999], 0.0);
    }

    #[test]
    fn volume_applies_to_every_sample_format() {
        let mut rig = Rig::new();
        let mut fader = Fader { now: 0.5 };
        rig.push(&[1.0; 8]);

        let mut signed = [0i16; 4];
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut signed,
            faded(&mut fader, 0.5, f32_to_i16),
        );
        assert_eq!(signed, [f32_to_i16(0.5); 4]);

        let mut unsigned = [0u16; 4];
        drain_into_convert(
            &mut rig.consumer,
            &rig.live,
            &rig.discard,
            &rig.short_reads,
            &mut unsigned,
            faded(&mut fader, 0.5, f32_to_u16),
        );
        assert_eq!(unsigned, [f32_to_u16(0.5); 4]);

        let mut float = [1.0f32; 4];
        fader.apply(&mut float, 0.5);
        assert_eq!(float, [0.5; 4]);
    }
}

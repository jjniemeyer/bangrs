use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

/// Sort one stream error by `kind` and mark `failed` if the stream has
/// died. Called from the device's error callback.
pub fn note_error(kind: cpal::ErrorKind, failed: &AtomicBool) -> Severity {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    match kind {
        // cpal re-prepares after an xrun and reroutes on a device change
        // by itself; a refused real-time priority only means more risk of
        // glitches.
        Xrun | RealtimeDenied | DeviceChanged => Severity::Recovered,
        _ => match failed.swap(true, Ordering::AcqRel) {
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
    /// producer-side `clear()` cannot drain the ring itself.
    discard: Arc<AtomicBool>,
    /// Incremented once per callback that could not be filled entirely from the
    /// ring — a starvation *window*, not a sample count. At ~5 ms quanta one
    /// ~100 ms starvation logs ~20 callbacks.
    short_reads: Arc<AtomicU64>,
    /// Set by the error callback once the stream has died (see
    /// `note_error`). The engine then reopens the device; cpal can't
    /// recover a lost device by itself and keeps polling it.
    failed: Arc<AtomicBool>,
}

impl CpalOutput {
    /// Open the default output device. Returns the output handle and the
    /// underlying cpal `Stream`, which the caller must keep alive for the
    /// duration of playback (stream lives on the audio thread; not `Send`).
    pub fn new() -> Result<(Self, Stream), AudioError> {
        Self::open(None)
    }

    /// Open the default output device with a specific sample rate, overriding
    /// the device default. Format and channels come from `default_output_config`.
    pub fn with_sample_rate(rate_hz: u32) -> Result<(Self, Stream), AudioError> {
        Self::open(Some(rate_hz))
    }

    fn open(rate_override_hz: Option<u32>) -> Result<(Self, Stream), AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Output("no default output device".into()))?;
        let supported = device
            .default_output_config()
            .map_err(|e| AudioError::Output(e.to_string()))?;
        let sample_format = supported.sample_format();
        let channels = supported.channels();
        let mut config: cpal::StreamConfig = supported.into();
        if let Some(rate) = rate_override_hz {
            config.sample_rate = rate;
        }
        let sample_rate = config.sample_rate;

        // `Consumer` is not `Clone`: split once here and move it into whichever
        // match arm is taken.
        let (producer, mut consumer) = RingBuffer::<f32>::new(RING_CAPACITY);
        let live = Arc::new(AtomicBool::new(false));
        let discard = Arc::new(AtomicBool::new(false));
        let short_reads = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        // A dead stream reports an error on every poll, thousands a
        // second: log only its first.
        let err_fn = {
            let failed = failed.clone();
            move |e: cpal::Error| match note_error(e.kind(), &failed) {
                Severity::Recovered => tracing::warn!("cpal stream error: {e}"),
                Severity::NewFailure => {
                    tracing::error!("cpal stream failed, reopening the device: {e}")
                }
                Severity::KnownFailure => {}
            }
        };

        let stream = match sample_format {
            SampleFormat::F32 => {
                let (live, discard, short_reads) =
                    (live.clone(), discard.clone(), short_reads.clone());
                device.build_output_stream(
                    config,
                    move |data: &mut [f32], _| {
                        drain_into(&mut consumer, &live, &discard, &short_reads, data)
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let (live, discard, short_reads) =
                    (live.clone(), discard.clone(), short_reads.clone());
                device.build_output_stream(
                    config,
                    move |data: &mut [i16], _| {
                        drain_into_convert(
                            &mut consumer,
                            &live,
                            &discard,
                            &short_reads,
                            data,
                            f32_to_i16,
                        )
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let (live, discard, short_reads) =
                    (live.clone(), discard.clone(), short_reads.clone());
                device.build_output_stream(
                    config,
                    move |data: &mut [u16], _| {
                        drain_into_convert(
                            &mut consumer,
                            &live,
                            &discard,
                            &short_reads,
                            data,
                            f32_to_u16,
                        )
                    },
                    err_fn,
                    None,
                )
            }
            other => {
                return Err(AudioError::UnsupportedFormat(format!(
                    "sample format {other:?}"
                )));
            }
        }
        .map_err(|e| AudioError::Output(e.to_string()))?;

        // The stream runs from here, but `live` is still false: the callback
        // writes silence rather than draining, so the engine can prefill the
        // ring before any real audio is pulled. `start()` flips it.
        // Do NOT defer `play()` to `start()`: `clear()` relies on callbacks
        // firing while not live to service the `discard` flag.
        stream
            .play()
            .map_err(|e| AudioError::Output(e.to_string()))?;

        Ok((
            Self {
                producer,
                sample_rate,
                channels,
                live,
                discard,
                short_reads,
                failed,
            },
            stream,
        ))
    }

    /// Count of callbacks that could not be filled entirely from the ring.
    /// Deliberately not wired to any `Event` yet — UI starvation policy is a
    /// later slice.
    pub fn short_reads(&self) -> u64 {
        self.short_reads.load(Ordering::Relaxed)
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
    if discard.swap(false, Ordering::AcqRel) {
        let n = consumer.slots();
        if n > 0
            && let Ok(chunk) = consumer.read_chunk(n)
        {
            chunk.commit_all();
        }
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
    conv: fn(f32) -> T,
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
        // in the refill loop's `while` condition. May briefly over-report after
        // `clear()` until the callback services `discard`; that can only cause
        // an under-fill on one refill iteration, and `start()` is not called
        // until the target is actually reached.
        RING_CAPACITY - self.producer.slots()
    }

    fn clear(&mut self) {
        // Go quiet first, so the callback cannot observe a half-emptied ring.
        self.live.store(false, Ordering::Release);
        // Ask the consumer (the only half that can reclaim slots) to discard
        // everything on its next callback.
        self.discard.store(true, Ordering::Release);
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
        self.failed.load(Ordering::Acquire)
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
    fn buffered_samples_tracks_pushes() {
        let mut rig = Rig::new();
        rig.push(&[0.1; 3]);
        rig.push(&[0.2; 2]);
        assert_eq!(rig.occupied(), 5);
    }

    #[test]
    fn errors_the_backend_recovers_from_leave_the_stream_alive() {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        let failed = AtomicBool::new(false);
        [Xrun, RealtimeDenied, DeviceChanged]
            .into_iter()
            .for_each(|kind| {
                assert_eq!(note_error(kind, &failed), Severity::Recovered, "{kind:?}")
            });
        assert!(!failed.load(Ordering::Acquire));
    }

    #[test]
    fn other_errors_mark_the_stream_failed() {
        use cpal::ErrorKind::{BackendError, DeviceNotAvailable, StreamInvalidated};
        [DeviceNotAvailable, BackendError, StreamInvalidated]
            .into_iter()
            .for_each(|kind| {
                let failed = AtomicBool::new(false);
                assert_eq!(note_error(kind, &failed), Severity::NewFailure, "{kind:?}");
                assert!(failed.load(Ordering::Acquire), "{kind:?}");
            });
    }

    #[test]
    fn a_failed_stream_reports_its_failure_once() {
        let failed = AtomicBool::new(false);
        let kinds = [
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::DeviceNotAvailable,
            cpal::ErrorKind::BackendError,
        ];
        let seen: Vec<_> = kinds.into_iter().map(|k| note_error(k, &failed)).collect();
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
        let failed = AtomicBool::new(true);
        assert_eq!(
            note_error(cpal::ErrorKind::Xrun, &failed),
            Severity::Recovered
        );
        assert!(
            failed.load(Ordering::Acquire),
            "an underrun doesn't revive a dead stream"
        );
    }
}

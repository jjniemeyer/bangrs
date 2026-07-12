//! The output stream must not go live against an empty ring.
//!
//! Regression tests for the startup/rate-switch underrun: `CpalOutput::open`
//! used to call `stream.play()` before any packet was decoded, so the cpal
//! callback drained an empty buffer and emitted silence ("Buffer underrun").
//! The contract is now: decode first, `start()` second.

use bangrs_audio::output::{FakeOutput, Output};

#[test]
fn fake_output_starts_not_live() {
    let out = FakeOutput::default();
    assert!(
        !out.is_live(),
        "a freshly opened output must not be live — the ring is still empty"
    );
}

#[test]
fn start_makes_output_live() {
    let mut out = FakeOutput::default();
    out.write(&[0.1, 0.2]);
    out.start();
    assert!(out.is_live(), "start() must bring the stream live");
}

#[test]
fn start_is_idempotent() {
    let mut out = FakeOutput::default();
    out.write(&[0.1]);
    out.start();
    out.start();
    assert!(out.is_live());
    assert_eq!(
        out.start_count, 1,
        "repeated start() must not restart an already-live stream"
    );
}

#[test]
fn writes_land_before_going_live() {
    // The engine's contract: everything written before start() is buffered, so
    // the callback never sees an empty ring on its first invocation.
    let mut out = FakeOutput::default();
    out.write(&[0.1, 0.2, 0.3]);
    out.write(&[0.4]);
    assert!(!out.is_live(), "still buffering");
    out.start();
    assert!(out.is_live());
    assert_eq!(out.buffers.len(), 2, "prefilled writes must be retained");
    assert_eq!(out.buffered_samples(), 4);
}

#[test]
fn buffered_samples_counts_written_samples() {
    let mut out = FakeOutput::default();
    assert_eq!(out.buffered_samples(), 0);
    out.write(&[0.1, 0.2, 0.3]);
    assert_eq!(out.buffered_samples(), 3);
    out.write(&[0.4, 0.5]);
    assert_eq!(out.buffered_samples(), 5);
}

#[test]
fn clear_empties_the_buffer_and_stops_liveness() {
    // Command::Play clears the ring before decoding the new track; the stream
    // must fall back to not-live so it cannot drain the empty ring.
    let mut out = FakeOutput::default();
    out.write(&[0.1, 0.2]);
    out.start();
    assert!(out.is_live());

    out.clear();
    assert_eq!(out.buffered_samples(), 0);
    assert!(
        !out.is_live(),
        "clearing the ring must take the stream back out of live state"
    );
}

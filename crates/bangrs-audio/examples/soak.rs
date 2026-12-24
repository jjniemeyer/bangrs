//! Soak the real engine on the default sound card and count dropouts.
//!
//! ```text
//! cargo run -p bangrs-audio --example soak -- --rate 192000 --seconds 60 --passes 5
//! cargo run -p bangrs-audio --example soak --release -- --rate 48000
//! ```
//!
//! Each pass starts a fresh engine, plays one generated WAV of `--seconds`
//! at `--rate` to its end, and reads the counters of every stream the
//! engine opened. A pass that never reaches the end of its track is
//! reported as stuck, apart from the counts. The fixture is a 300 Hz sine,
//! silent unless `--amplitude` is given: dropouts don't depend on what is
//! played, and a soak takes minutes.
//!
//! The result is a Markdown table with the environment under it, to paste
//! into a report. The exit code is 1 if any pass got stuck or failed.

use bangrs_audio::negotiate::ConfigRange;
use bangrs_audio::{AudioError, Command, CpalDevice, CpalOutput, Device, StreamHealth, run_with};
use bangrs_core::{Event, Library};
use bangrs_scan::{FilesystemScanner, Scanner};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long past the track's length a pass may run before it counts as
/// stuck.
const GRACE: Duration = Duration::from_secs(20);

struct Args {
    rate: u32,
    seconds: u32,
    passes: usize,
    amplitude: f32,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        rate: 48_000,
        seconds: 60,
        passes: 5,
        amplitude: 0.0,
    };
    let mut words = std::env::args().skip(1);
    while let Some(flag) = words.next() {
        let value = words
            .next()
            .ok_or_else(|| format!("{flag} needs a value"))?;
        let bad = |e: &dyn std::fmt::Display| format!("{flag} {value}: {e}");
        match flag.as_str() {
            "--rate" => args.rate = value.parse().map_err(|e| bad(&e))?,
            "--seconds" => args.seconds = value.parse().map_err(|e| bad(&e))?,
            "--passes" => args.passes = value.parse().map_err(|e| bad(&e))?,
            "--amplitude" => args.amplitude = value.parse().map_err(|e| bad(&e))?,
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    Ok(args)
}

/// A 16-bit stereo WAV of a 300 Hz sine.
fn write_fixture(path: &Path, args: &Args) -> std::io::Result<()> {
    let frames = args.rate * args.seconds;
    let data_len = frames * 4;
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data_len).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&args.rate.to_le_bytes())?;
    file.write_all(&(args.rate * 4).to_le_bytes())?;
    file.write_all(&4u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_len.to_le_bytes())?;
    let step = 300.0 * std::f64::consts::TAU / f64::from(args.rate);
    let peak = f64::from(args.amplitude.clamp(0.0, 1.0)) * f64::from(i16::MAX);
    (0..frames).try_for_each(|i| {
        let sample = ((f64::from(i) * step).sin() * peak) as i16;
        file.write_all(&sample.to_le_bytes())?;
        file.write_all(&sample.to_le_bytes())
    })?;
    file.flush()
}

/// The sound card, keeping the health record of every stream it opens.
struct SoakDevice {
    inner: CpalDevice,
    opened: Arc<Mutex<Vec<Arc<StreamHealth>>>>,
}

impl Device for SoakDevice {
    type Out = CpalOutput;
    fn open(&mut self, rate_hz: Option<u32>) -> Result<CpalOutput, AudioError> {
        let output = self.inner.open(rate_hz)?;
        self.opened.lock().unwrap().push(output.health());
        Ok(output)
    }
    fn supported(&self) -> Result<Vec<ConfigRange>, AudioError> {
        self.inner.supported()
    }
}

enum Outcome {
    Played,
    /// The track never ended: the stream stopped pulling.
    Stuck,
    Failed(String),
}

struct Pass {
    outcome: Outcome,
    xruns: u64,
    short_reads: u64,
    /// Streams the engine opened. Two is normal when the rate differs from
    /// the device default; more means it reopened a dead one.
    opens: usize,
    dead_streams: usize,
    starved_events: usize,
    /// Seconds into the pass at which new dropouts were seen, to tell a
    /// rough start from stutter in the middle.
    dropouts_at: Vec<f32>,
    took: Duration,
}

/// How often the counters are read while a pass runs.
const POLL: Duration = Duration::from_millis(100);

fn dropouts(healths: &Mutex<Vec<Arc<StreamHealth>>>) -> u64 {
    let healths = healths.lock().unwrap();
    healths.iter().map(|h| h.xruns() + h.short_reads()).sum()
}

fn run_pass(library: Arc<Library>, seconds: u32) -> Pass {
    let track = library.tracks()[0].id;
    let opened = Arc::new(Mutex::new(Vec::new()));
    let (cmd, cmd_rx) = mpsc::sync_channel(32);
    let (ev_tx, events) = crossbeam_channel::unbounded();
    let engine = {
        let opened = opened.clone();
        // The cpal stream is `!Send`: build the device on the engine thread.
        std::thread::spawn(move || {
            let device = SoakDevice {
                inner: CpalDevice::default(),
                opened,
            };
            run_with(device, library, cmd_rx, ev_tx, Arc::new(AtomicU64::new(0)));
        })
    };

    let began = Instant::now();
    let deadline = began + Duration::from_secs(u64::from(seconds)) + GRACE;
    cmd.send(Command::Play(track)).unwrap();
    let mut starved_events = 0;
    let mut dropouts_at = Vec::new();
    let mut seen = 0;
    let outcome = loop {
        let now = dropouts(&opened);
        if now > seen {
            dropouts_at.push(began.elapsed().as_secs_f32());
        }
        seen = now;
        let left = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(left.min(POLL)) {
            Ok(Event::TrackEnded { .. }) => break Outcome::Played,
            Ok(Event::TrackFailed { reason, .. } | Event::FatalError(reason)) => {
                break Outcome::Failed(reason);
            }
            Ok(Event::Starved { .. }) => starved_events += 1,
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Timeout) if left.is_zero() => {
                break Outcome::Stuck;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                break Outcome::Failed("the engine stopped".into());
            }
        }
    };
    // Read the counters now. The track has ended for the decoder, but the
    // ring still holds its last quarter second, so the stream hasn't run
    // dry yet. After that every callback would count as a short read.
    let healths = opened.lock().unwrap().clone();
    let pass = Pass {
        outcome,
        xruns: healths.iter().map(|h| h.xruns()).sum(),
        short_reads: healths.iter().map(|h| h.short_reads()).sum(),
        opens: healths.len(),
        dead_streams: healths.iter().filter(|h| h.failed()).count(),
        starved_events,
        dropouts_at,
        took: began.elapsed(),
    };
    let _ = cmd.send(Command::Shutdown);
    let _ = engine.join();
    pass
}

/// The first line a command prints, or a note that it could not run.
fn first_line(program: &str, args: &[&str]) -> String {
    std::process::Command::new(program)
        .args(args)
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| format!("({program} not available)"))
}

fn pipewire_setting(key: &str) -> String {
    let needle = format!("key:'{key}'");
    std::process::Command::new("pw-metadata")
        .args(["-n", "settings"])
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find(|line| line.contains(&needle))
                .and_then(|line| line.split("value:'").nth(1))
                .and_then(|rest| rest.split('\'').next())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".into())
}

fn print_environment() {
    let governor = std::fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "unknown".into());
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    println!("- kernel: {}", first_line("uname", &["-r"]));
    println!("- rustc: {}", first_line("rustc", &["--version"]));
    println!(
        "- PipeWire: quantum {}, rate {}",
        pipewire_setting("clock.quantum"),
        pipewire_setting("clock.rate")
    );
    println!("- CPU: {cores} cores, governor {governor}");
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}\nusage: soak [--rate HZ] [--seconds N] [--passes N] [--amplitude 0..1]");
            return ExitCode::from(2);
        }
    };
    let profile = match cfg!(debug_assertions) {
        true => "debug",
        false => "release",
    };

    let dir = tempfile::tempdir().expect("no temporary directory");
    write_fixture(&dir.path().join("soak.wav"), &args).expect("could not write the fixture");
    let tracks: Vec<_> = FilesystemScanner::new()
        .scan(dir.path())
        .map(|t| t.expect("could not scan the fixture"))
        .collect();
    let library = Arc::new(Library::new(tracks));

    println!(
        "### {profile}, {} Hz, {} passes of {} s\n",
        args.rate, args.passes, args.seconds
    );
    println!(
        "| pass | outcome | xruns | short reads | dropouts at (s) | opens | dead streams | Starved events | took |"
    );
    println!("|---|---|---|---|---|---|---|---|---|");
    let passes: Vec<Pass> = (1..=args.passes)
        .map(|n| {
            let pass = run_pass(library.clone(), args.seconds);
            let outcome = match &pass.outcome {
                Outcome::Played => "played".to_owned(),
                Outcome::Stuck => "STUCK".to_owned(),
                Outcome::Failed(reason) => format!("FAILED: {reason}"),
            };
            let at: Vec<String> = pass
                .dropouts_at
                .iter()
                .take(8)
                .map(|s| format!("{s:.1}"))
                .collect();
            let more = match pass.dropouts_at.len() {
                0..=8 => "",
                _ => " …",
            };
            println!(
                "| {n} | {outcome} | {} | {} | {}{more} | {} | {} | {} | {:.1} s |",
                pass.xruns,
                pass.short_reads,
                at.join(" "),
                pass.opens,
                pass.dead_streams,
                pass.starved_events,
                pass.took.as_secs_f32()
            );
            pass
        })
        .collect();

    let played = passes
        .iter()
        .filter(|p| matches!(p.outcome, Outcome::Played))
        .count();
    println!(
        "\n{played} of {} played through. Totals: {} xruns, {} short reads, {} dead streams.\n",
        passes.len(),
        passes.iter().map(|p| p.xruns).sum::<u64>(),
        passes.iter().map(|p| p.short_reads).sum::<u64>(),
        passes.iter().map(|p| p.dead_streams).sum::<usize>(),
    );
    print_environment();

    match played == passes.len() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    }
}

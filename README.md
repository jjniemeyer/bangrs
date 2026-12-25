# bangrs

A minimal desktop music player built in Rust. A learning project — the goal is to explore [Slint](https://slint.dev/) for desktop UI, [cpal](https://github.com/RustAudio/cpal) for audio output, and [symphonia](https://github.com/pdeljanov/Symphonia) for decoding, under a GPL-licensed workspace.

It scans a folder of `mp3` / `flac` / `wav` / `ogg` files, lets you browse it by folder or artist, and plays an album through the default audio device.

![The bangrs window in the dark theme: albums on the left, tracks on the right, and the player bar below](docs/window-dark.png)

## Workspace layout

Five crates under `crates/`, each depending only on what's below it:

| Crate | Role |
|---|---|
| `bangrs-core` | Domain types and logic with no I/O: `Library`, `Track`, the folder/artist browser, play order, and the `ViewModel` reducer over `Event`s. |
| `bangrs-scan` | Filesystem scanning with `walkdir` and `lofty`. `Scanner` trait with `FilesystemScanner` and `FakeScanner`. |
| `bangrs-art` | Missing covers: downloads them from the Cover Art Archive and keeps them on disk. |
| `bangrs-audio` | Playback: decoding with symphonia, output through cpal, and the engine loop (`run_with`) driven by `Command`s. |
| `bangrs-ui` | The Slint GUI binary. Wires the window to the core, the scanner, the cover downloads and the audio engine. |

## Requirements

- Rust stable (edition 2024).
- Linux / macOS / Windows desktop with a working default output device.
- Linux: ALSA dev libs for cpal, plus Wayland/X11 deps for Slint. On Arch this is roughly:
  ```
  pacman -S alsa-lib libxkbcommon fontconfig
  ```

## Build & run

```bash
cargo run -p bangrs-ui              # debug build
cargo run --release -p bangrs-ui    # release build (takes a while; Slint's dep tree is large)
```

1. Click **Pick Library** and choose a folder containing audio files. Next
   time, bangrs opens it by itself.
2. Browse by **Folders** or **Artists** on the left. The open album's tracks
   show on the right.
3. Double-click a track to play it. The album plays from there to its end.
   The buttons at the bottom pause, stop, and move back and forward.
   **Previous** restarts the track after its first 3 seconds.
   Drag the bar below them to move within the track.

## The window

![The same window in the light theme](docs/window-light.png)

- **Theme**: the menu at the top right has System, Light and Dark. System
  follows your desktop.
- **Sidebar**: the first button at the top hides and shows it.
- **Year**: shown when your files have one. An album scanned before version
  0.5.0 has its tags read the first time you open it. **Rescan** saves the
  years for good.
- **Keys**, once you have clicked in a list:

| Key | Tracks | Browser |
|---|---|---|
| Up, Down, Page Up, Page Down, Home, End | Select | Move the outline |
| Enter | Play | Open |
| Space | Play or pause | Play or pause |

bangrs remembers the theme, the sidebar and the volume.

With the focus on the bar or the volume, Left and Right move by 5%.

## Your library

bangrs reads a folder once and saves the result, so it opens at once from
then on. Each time, it checks the folder and reads only new or changed files.

- **Rescan** reads every file again. Use it if a change doesn't show up, for
  example after a tag editor that keeps the file's date.
- **An unplugged drive** doesn't empty your library. bangrs says the folder
  can't be read, and keeps what it has.
- **Where it is kept**: `~/.cache/bangrs` on Linux, or your system's cache
  folder elsewhere. It is safe to delete: the next launch scans again. Your
  music files are never changed.

## Missing artwork

Covers embedded in your files always show. For albums without one, turn on **Download missing artwork**. It is off by default, and your choice is remembered.

- **What is fetched**: when you open an album without a cover, bangrs asks the [Cover Art Archive](https://coverartarchive.org/) for its front cover, at most one per second. The album needs a MusicBrainz release ID in its tags, which [MusicBrainz Picard](https://picard.musicbrainz.org/) can add.
- **What is sent**: the release ID, and `bangrs-<version>` as the User-Agent. The archive passes the request on to the Internet Archive, which stores the pictures. Both see your IP address, as with any download.
- **Where covers are kept**: `~/.cache/bangrs/covers` on Linux, or your system's cache folder elsewhere. Your music files are never changed.
- **No cover appears?** The archive may not have one, and bangrs then waits 30 days before asking again. To see failed downloads, start bangrs with `RUST_LOG=warn`.
- **Processor**: on x86-64, downloads need one from about 2014 or later (AVX2, BMI and ADX). The rest of bangrs works without it.

## Tests

```bash
cargo test --workspace --no-fail-fast                       # everything
cargo test -p bangrs-core                                   # one crate
cargo test -p bangrs-audio -- --ignored                     # hardware tests (need a real output device)
```

To soak the audio engine on your sound card and count dropouts (silent unless you pass `--amplitude`):

```bash
cargo run -p bangrs-audio --example soak -- --rate 192000 --seconds 60 --passes 5
```

Scan fixtures (`crates/bangrs-scan/tests/fixtures/`) are generated by `gen-fixtures.sh` and committed alongside the script. Regenerate with `sox`, `ffmpeg`, `id3v2` installed.

## License

GPL-3.0-or-later. See `Cargo.toml` workspace metadata.

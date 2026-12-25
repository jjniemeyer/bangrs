//! UI-thread side effects from the pick-library worker.
//!
//! The dispatched closure (which is `Send + 'static`) cannot capture the
//! `Rc<RefCell<...>>` cells living in `main.rs`. We thread the side effects
//! through a `Send + Sync` trait object instead. The production impl
//! (`MainSideEffects`) holds `Arc<Mutex<...>>` companions for `link`, `vm`,
//! and `handlers`, plus a `slint::Weak<MainWindow>` for `bind` reachability.

use crate::PlayerHandle;
use crate::artwork::Artwork;
use crate::handlers::{ActivationHandler, CommandSink, SelectionHandler, wire_handlers};
use bangrs_audio::{Event, Volume};
use bangrs_core::{
    Change, Cover, EntryKind, Library, ReleaseId, Step, Track, TrackId, ViewModel, scan_summary,
    update_summary,
};
use camino::Utf8PathBuf;
use slint::{Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub trait UiSideEffects: Send + Sync {
    /// A finished scan that read at least one track, or found no files: install
    /// the new library via `Command::SetLibrary` on the persistent engine, rewire
    /// the selection/activation handlers, refresh the view model, clear the
    /// selection, and show the summary (`skipped` files failed to read).
    fn apply_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize);

    /// A scan where every file failed: surface the error in the banner without
    /// disturbing the currently-loaded library or its engine.
    fn set_banner(&self, message: String);

    /// Files seen so far by a running scan, including ones that failed.
    fn scan_progress(&self, files_seen: usize);

    /// The same library after a check or a rescan. The browser stays where
    /// it is, and playback goes on.
    fn update_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize, change: Change);

    /// Replace the status line.
    fn say(&self, status: String);
}

pub struct EngineLink {
    pub handle: PlayerHandle,
    pub ev_rx: crossbeam_channel::Receiver<Event>,
    pub track_ids: Vec<TrackId>,
}

pub fn spawn_engine(library: Arc<Library>, track_ids: Vec<TrackId>, volume: Volume) -> EngineLink {
    use bangrs_audio::{AudioEngine, CpalEngine};

    let (cmd_tx, cmd_rx) = mpsc::sync_channel(32);
    let (ev_tx, ev_rx) = crossbeam_channel::bounded(64);
    let position = Arc::new(AtomicU64::new(0));

    let pos_audio = position.clone();
    let lib_audio = library.clone();
    thread::spawn(move || {
        CpalEngine { volume }.run(lib_audio, cmd_rx, ev_tx, pos_audio);
    });

    let handle = PlayerHandle::new(cmd_tx, position);
    EngineLink {
        handle,
        ev_rx,
        track_ids,
    }
}

/// The covers the window shows now, so each is converted only when it
/// changes.
#[derive(Default)]
pub struct WindowCovers {
    pub shown: Option<Cover>,
    pub playing: Option<Cover>,
}

/// Copy a cover into a Slint image. No cover is an image of width 0.
fn to_image(cover: Option<&Cover>) -> Image {
    cover
        .map(|c| {
            let (w, h) = c.size();
            let px = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(c.rgba(), w, h);
            Image::from_rgba8(px)
        })
        .unwrap_or_default()
}

/// Store `next` in `now`, and return its image if that is a change.
fn changed(now: &mut Option<Cover>, next: Option<Cover>) -> Option<Image> {
    (*now != next).then(|| {
        *now = next;
        to_image(now.as_ref())
    })
}

pub struct MainSideEffects {
    pub link: Arc<Mutex<EngineLink>>,
    pub vm: Arc<Mutex<ViewModel>>,
    pub handlers: Arc<Mutex<Option<(SelectionHandler, ActivationHandler)>>>,
    pub window_weak: slint::Weak<crate::MainWindow>,
    pub covers: Mutex<WindowCovers>,
    pub artwork: Artwork,
    pub settings: crate::settings::Settings,
    /// Shared with the sound card callback.
    pub volume: Volume,
    /// Albums whose years are missing go to the thread in `years.rs`.
    pub years: mpsc::Sender<Vec<(TrackId, Utf8PathBuf)>>,
}

impl MainSideEffects {
    /// One browser step from the window. Selecting a track changes only
    /// the view model: the window already shows the highlight. Every other
    /// step redraws both lists.
    pub fn navigate(&self, step: Step) {
        let redraw = !matches!(step, Step::Select(_));
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            *vm = vm.clone().navigate(step);
            vm.clone()
        };
        if redraw {
            self.show(&vm);
        }
    }

    /// Play on a listed row. Paused on the playing track's row, it
    /// resumes. Otherwise it plays the listed tracks from `row` on.
    pub fn play_from(&self, row: i32) {
        let vm = self.vm.lock().unwrap().clone();
        if vm.play_resumes() {
            let _ = self.link.lock().unwrap().handle.resume();
            return;
        }
        self.handlers
            .lock()
            .unwrap()
            .iter()
            .for_each(|(_, activate)| activate(row));
        if let Ok(start) = usize::try_from(row) {
            let ids: Vec<TrackId> = vm.tracks.iter().map(|r| r.id).collect();
            *self.vm.lock().unwrap() = vm.start_list(&ids, start);
        }
    }

    /// After a format switch: the playing track finishes, and its album
    /// goes on in the new format, both ways. Sends nothing when nothing
    /// plays.
    pub fn send_around(&self) {
        let vm = self.vm.lock().unwrap().clone();
        if let Some((before, after)) = vm.around() {
            *self.vm.lock().unwrap() = vm.set_upcoming(&after);
            let _ = self.link.lock().unwrap().handle.set_list(before, after);
        }
    }

    /// Copy the playback state and both covers into the window, and move
    /// the highlight when the playing track changes. The timer in
    /// `main.rs` calls this after it applies engine events.
    pub fn refresh(&self, w: &crate::MainWindow, vm: &ViewModel) {
        let before = w.get_current_track_id();
        crate::bind(w, vm);
        if w.get_current_track_id() != before {
            w.set_selected_row(vm.selected_row());
        }
        let mut now = self.covers.lock().unwrap();
        changed(&mut now.shown, vm.shown_cover())
            .into_iter()
            .for_each(|i| w.set_shown_cover(i));
        changed(&mut now.playing, vm.playing_cover())
            .into_iter()
            .for_each(|i| w.set_playing_cover(i));
    }

    /// A cover from the worker. Runs on the UI thread, like the timer in
    /// `main.rs`, which writes the view model back after each tick.
    pub fn cover_arrived(&self, release: ReleaseId, cover: Cover) {
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            *vm = vm.clone().add_cover(release, cover);
            vm.clone()
        };
        if let Some(w) = self.window_weak.upgrade() {
            self.refresh(&w, &vm);
        }
    }

    /// Ask for the open album's missing years. A failed send means the
    /// thread is gone, and the album simply shows no year.
    fn ask_for_years(&self, vm: &ViewModel) {
        Some(vm.wanted_years())
            .filter(|files| !files.is_empty())
            .into_iter()
            .for_each(|files| {
                let _ = self.years.send(files);
            });
    }

    /// Years from the thread. Runs on the UI thread, like
    /// `cover_arrived`.
    pub fn years_arrived(&self, found: HashMap<TrackId, Option<u16>>) {
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            *vm = vm.clone().add_years(found);
            vm.clone()
        };
        if let Some(w) = self.window_weak.upgrade() {
            show_heading(&w, &vm);
        }
    }

    /// The switch. Turning it on also asks for the open album's cover.
    pub fn set_download_artwork(&self, on: bool) {
        self.artwork.online.store(on, Ordering::Relaxed);
        if let Err(e) = self.artwork.setting.save(on) {
            tracing::warn!("couldn't save the artwork setting: {e}");
        }
        if on {
            let vm = self.vm.lock().unwrap().clone();
            self.ask_for_cover(&vm);
        }
    }

    /// Ask for the open album's cover if it has none. A failed send means
    /// the worker is gone, and the album simply shows no cover.
    fn ask_for_cover(&self, vm: &ViewModel) {
        vm.wanted_cover().into_iter().for_each(|id| {
            let _ = self.artwork.requests.send(id);
        });
    }

    /// Point Play at the listed tracks and copy the browser into the
    /// window. Called without the view model locked, since Slint may call
    /// back into it.
    fn show(&self, vm: &ViewModel) {
        let ids: Vec<TrackId> = vm.tracks.iter().map(|r| r.id).collect();
        {
            let mut link = self.link.lock().unwrap();
            let sink: Arc<dyn CommandSink> = Arc::new(link.handle.clone());
            *self.handlers.lock().unwrap() = Some(wire_handlers(sink, Arc::new(ids.clone())));
            link.track_ids = ids;
        }
        if let Some(w) = self.window_weak.upgrade() {
            show_browser(&w, vm);
            self.refresh(&w, vm);
        }
        self.ask_for_cover(vm);
        self.ask_for_years(vm);
    }
}

/// Copy the browser's state into the window: both lists, their
/// highlights, Back, the view switch and the formats.
pub fn show_browser(w: &crate::MainWindow, vm: &ViewModel) {
    if let Some(m) = w
        .get_tracks()
        .as_any()
        .downcast_ref::<crate::TrackListModel>()
    {
        m.replace_all(&vm.tracks);
    }
    let icon = match vm.nav.entry_kind() {
        EntryKind::Folder => crate::RowIcon::Folder,
        EntryKind::Artist => crate::RowIcon::Artist,
        EntryKind::Album => crate::RowIcon::Album,
    };
    let entries: Vec<crate::RowItem> = vm
        .nav
        .entries(&vm.catalog)
        .into_iter()
        .map(|name| crate::RowItem {
            title: name.as_str().into(),
            label: name.into(),
            icon,
            ..Default::default()
        })
        .collect();
    w.set_entries(ModelRc::new(VecModel::from(entries)));
    // Setting these from Rust fires no callback (they are two-way bound to
    // the lists' `current-item`).
    w.set_entry_row(vm.nav.entry_row());
    w.set_selected_row(vm.selected_row());
    w.set_can_go_back(vm.nav.can_go_back());
    w.set_browse_mode(match vm.nav.mode {
        bangrs_core::BrowseMode::Folders => 0,
        bangrs_core::BrowseMode::Artists => 1,
    });
    let formats: Vec<SharedString> = vm
        .catalog
        .formats
        .iter()
        .map(|f| f.label().into())
        .collect();
    w.set_formats(ModelRc::new(VecModel::from(formats)));
    w.set_format(vm.nav.format.map(|f| f.label()).unwrap_or_default().into());
    show_heading(w, vm);
}

fn show_heading(w: &crate::MainWindow, vm: &ViewModel) {
    let heading = vm.heading().unwrap_or_default();
    w.set_album_title(heading.title.into());
    w.set_album_artist(heading.artist.into());
    w.set_album_details(heading.details.into());
}

fn utf8(path: PathBuf) -> Utf8PathBuf {
    Utf8PathBuf::from_path_buf(path)
        .unwrap_or_else(|p| Utf8PathBuf::from(p.to_string_lossy().into_owned()))
}

impl UiSideEffects for MainSideEffects {
    fn apply_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize) {
        let loaded = tracks.len();
        let library = Arc::new(Library::new(tracks));
        let _ = self
            .link
            .lock()
            .unwrap()
            .handle
            .set_library(library.clone());

        // The browser starts again at the root with nothing selected, so no
        // row from the old library can arm Play.
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            *vm = ViewModel {
                status: Some(scan_summary(loaded, skipped)),
                ..vm.clone().set_library(library, &utf8(path))
            };
            vm.clone()
        };
        self.show(&vm);
    }
    fn set_banner(&self, message: String) {
        {
            let mut vm = self.vm.lock().unwrap();
            vm.error_banner = Some(message);
            vm.status = None;
        }
        if let Some(w) = self.window_weak.upgrade() {
            let vm = self.vm.lock().unwrap();
            crate::bind(&w, &vm);
        }
    }

    fn scan_progress(&self, files_seen: usize) {
        {
            let mut vm = self.vm.lock().unwrap();
            vm.status = Some(format!("Scanning\u{2026} {files_seen} files"));
        }
        if let Some(w) = self.window_weak.upgrade() {
            let vm = self.vm.lock().unwrap();
            crate::bind(&w, &vm);
        }
    }

    fn update_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize, change: Change) {
        let status = update_summary(tracks.len(), skipped, change);
        let library = Arc::new(Library::new(tracks));
        let link = self.link.lock().unwrap().handle.clone();
        let _ = link.set_library(library.clone());
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            *vm = ViewModel {
                status: Some(status),
                ..vm.clone().update_library(library, &utf8(path))
            };
            vm.clone()
        };
        self.show(&vm);
    }

    fn say(&self, status: String) {
        let vm = {
            let mut vm = self.vm.lock().unwrap();
            vm.status = Some(status);
            vm.clone()
        };
        if let Some(w) = self.window_weak.upgrade() {
            crate::bind(&w, &vm);
        }
    }
}

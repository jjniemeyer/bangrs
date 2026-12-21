//! UI-thread side effects from the pick-library worker.
//!
//! The dispatched closure (which is `Send + 'static`) cannot capture the
//! `Rc<RefCell<...>>` cells living in `main.rs`. We thread the side effects
//! through a `Send + Sync` trait object instead. The production impl
//! (`MainSideEffects`) holds `Arc<Mutex<...>>` companions for `link`, `vm`,
//! and `handlers`, plus a `slint::Weak<MainWindow>` for `bind` reachability.

use crate::PlayerHandle;
use crate::handlers::{ActivationHandler, CommandSink, SelectionHandler, wire_handlers};
use bangrs_audio::Event;
use bangrs_core::{Library, Step, Track, TrackId, ViewModel, scan_summary};
use camino::Utf8PathBuf;
use slint::Model;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub trait UiSideEffects: Send + Sync {
    /// A finished scan that read at least one track, or found no files:
    /// install the library, rewire the handlers, refresh the view model,
    /// clear the selection, and show the summary (`skipped` files failed).
    fn apply_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize);

    /// A scan where every file failed: show the error in the banner without
    /// disturbing the loaded library or its engine.
    fn set_banner(&self, message: String);

    /// Files seen so far by a running scan, including ones that failed.
    fn scan_progress(&self, files_seen: usize);
}

pub struct EngineLink {
    pub handle: PlayerHandle,
    pub ev_rx: crossbeam_channel::Receiver<Event>,
    pub track_ids: Vec<TrackId>,
}

pub fn spawn_engine(library: Arc<Library>, track_ids: Vec<TrackId>) -> EngineLink {
    use bangrs_audio::{AudioEngine, CpalEngine};

    let (cmd_tx, cmd_rx) = mpsc::sync_channel(32);
    let (ev_tx, ev_rx) = crossbeam_channel::bounded(64);
    let position = Arc::new(AtomicU64::new(0));

    let pos_audio = position.clone();
    let lib_audio = library.clone();
    thread::spawn(move || {
        CpalEngine.run(lib_audio, cmd_rx, ev_tx, pos_audio);
    });

    let handle = PlayerHandle::new(cmd_tx, position);
    EngineLink {
        handle,
        ev_rx,
        track_ids,
    }
}

pub struct MainSideEffects {
    pub link: Arc<Mutex<EngineLink>>,
    pub vm: Arc<Mutex<ViewModel>>,
    pub handlers: Arc<Mutex<Option<(SelectionHandler, ActivationHandler)>>>,
    pub window_weak: slint::Weak<crate::MainWindow>,
}

impl MainSideEffects {
    /// One browser step from the window. Red: updates the view model only.
    pub fn navigate(&self, step: Step) {
        let mut vm = self.vm.lock().unwrap();
        *vm = vm.clone().navigate(step);
    }
}

impl UiSideEffects for MainSideEffects {
    fn apply_library(&self, path: PathBuf, tracks: Vec<Track>, skipped: usize) {
        let loaded = tracks.len();
        let root = Utf8PathBuf::from_path_buf(path)
            .unwrap_or_else(|p| Utf8PathBuf::from(p.to_string_lossy().into_owned()));
        let track_ids: Vec<TrackId> = tracks.iter().map(|t| t.id).collect();
        let library = Arc::new(Library::new(tracks));

        {
            let mut link = self.link.lock().unwrap();
            let _ = link.handle.set_library(library.clone());
            let sink: Arc<dyn CommandSink> = Arc::new(link.handle.clone());
            *self.handlers.lock().unwrap() = Some(wire_handlers(sink, Arc::new(track_ids.clone())));
            link.track_ids = track_ids;
        }

        let updated = ViewModel {
            status: Some(scan_summary(loaded, skipped)),
            ..self.vm.lock().unwrap().clone().set_library(library, &root)
        };
        *self.vm.lock().unwrap() = updated;

        if let Some(w) = self.window_weak.upgrade() {
            let vm = self.vm.lock().unwrap();
            if let Some(m) = w
                .get_tracks()
                .as_any()
                .downcast_ref::<crate::TrackListModel>()
            {
                m.replace_all(&vm.tracks);
            }
            // With `current-item <=> selected-row`, this also clears the
            // list's highlight. Setting it from Rust fires no callback, so
            // the Rust reset above is still needed.
            w.set_selected_row(-1);
            crate::bind(&w, &vm);
        }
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
}

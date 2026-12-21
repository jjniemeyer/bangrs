//! The window's callbacks, wired once at startup. `main.rs` and the
//! headless tests both call `wire_window`, so the tests drive the same
//! wiring the app runs.

use crate::MainWindow;
use crate::side_effects::MainSideEffects;
use bangrs_core::Step;
use std::sync::Arc;

/// Wire every callback except Pick Library, which needs the picker,
/// scanner and dispatcher, and stays in `main.rs`.
pub fn wire_window(window: &MainWindow, fx: Arc<MainSideEffects>) {
    let f = fx.clone();
    window.on_selection_changed(move |row| f.navigate(Step::Select(row)));

    let f = fx.clone();
    window.on_track_activated(move |row| {
        f.handlers
            .lock()
            .unwrap()
            .iter()
            .for_each(|(_, activate)| activate(row));
    });

    // The window calls this only when its list has no highlight, so it
    // never starts a track: it resumes a paused one.
    let f = fx.clone();
    window.on_play_clicked(move || {
        let _ = f.link.lock().unwrap().handle.resume();
    });

    let f = fx.clone();
    window.on_pause_clicked(move || {
        let _ = f.link.lock().unwrap().handle.pause();
    });

    window.on_stop_clicked(move || {
        let _ = fx.link.lock().unwrap().handle.stop();
    });
}

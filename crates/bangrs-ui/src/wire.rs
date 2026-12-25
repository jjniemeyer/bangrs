//! The window's callbacks, wired once at startup. `main.rs` and the
//! headless tests both call `wire_window`, so the tests drive the same
//! wiring the app runs.

use crate::MainWindow;
use crate::settings::{Settings, Theme};
use crate::side_effects::MainSideEffects;
use bangrs_core::{BrowseMode, Step};
use std::sync::Arc;
use std::time::Duration;

/// Wire every callback except Pick Library, which needs the picker,
/// scanner and dispatcher, and stays in `main.rs`.
pub fn wire_window(window: &MainWindow, fx: Arc<MainSideEffects>) {
    wire_settings(window, &fx);

    let f = fx.clone();
    window.on_selection_changed(move |row| f.navigate(Step::Select(row)));

    let f = fx.clone();
    window.on_track_activated(move |row| f.play_from(row));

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

    let f = fx.clone();
    window.on_stop_clicked(move || {
        let _ = f.link.lock().unwrap().handle.stop();
    });

    let f = fx.clone();
    window.on_mode_chosen(move |i| {
        let mode = match i {
            1 => BrowseMode::Artists,
            _ => BrowseMode::Folders,
        };
        f.navigate(Step::Mode(mode));
    });

    let f = fx.clone();
    window.on_entry_opened(move |row| f.navigate(Step::Open(row)));

    let f = fx.clone();
    window.on_back_clicked(move || f.navigate(Step::Back));

    let f = fx.clone();
    window.on_download_artwork_toggled(move |on| f.set_download_artwork(on));

    let f = fx.clone();
    window.on_previous_clicked(move || {
        let _ = f.link.lock().unwrap().handle.previous();
    });

    let f = fx.clone();
    window.on_skip_clicked(move || {
        let _ = f.link.lock().unwrap().handle.next();
    });

    let f = fx.clone();
    window.on_seek_requested(move |ms| {
        let to = Duration::from_millis(u64::try_from(ms).unwrap_or(0));
        let _ = f.link.lock().unwrap().handle.seek(to);
    });

    window.on_format_chosen(move |label| {
        fx.navigate(Step::Format(label.to_string()));
        fx.send_around();
    });
}

/// Put the saved choices in the window. Called before it opens.
pub fn restore_settings(window: &MainWindow, settings: &Settings) {
    window.set_theme_mode(settings.theme().index());
    window.set_sidebar_hidden(settings.hide_sidebar.is_on());
    window.set_volume(settings.volume());
    window.set_heard_volume(settings.volume());
}

fn wire_settings(window: &MainWindow, fx: &Arc<MainSideEffects>) {
    let f = fx.clone();
    window.on_theme_chosen(move |i| {
        if let Err(e) = f.settings.save_theme(Theme::from_index(i)) {
            tracing::warn!("couldn't save the theme: {e}");
        }
    });

    let f = fx.clone();
    window.on_sidebar_toggled(move |hidden| {
        if let Err(e) = f.settings.hide_sidebar.save(hidden) {
            tracing::warn!("couldn't save the sidebar setting: {e}");
        }
    });

    let f = fx.clone();
    window.on_volume_edited(move |level| f.volume.set(level));

    let f = fx.clone();
    window.on_volume_released(move |level| {
        if let Err(e) = f.settings.save_volume(level) {
            tracing::warn!("couldn't save the volume: {e}");
        }
    });
}

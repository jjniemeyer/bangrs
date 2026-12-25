pub mod artwork;
pub mod dispatcher;
pub mod handle;
pub mod handlers;
pub mod library_work;
pub mod pick_state;
pub mod picker;
pub mod settings;
pub mod side_effects;
pub mod track_list_model;
pub mod wire;
pub mod years;

pub use handle::PlayerHandle;
pub use library_work::{LibraryWork, on_pick_library, open_last, rescan};
pub use pick_state::PickState;
pub use track_list_model::TrackListModel;
pub use wire::{restore_settings, wire_window};

slint::include_modules!();

use bangrs_core::{NowPlaying, TrackId, ViewModel};

pub fn bind(window: &MainWindow, vm: &ViewModel) {
    window.set_is_playing(vm.is_playing);
    window.set_is_paused(vm.is_paused);
    window.set_shows_pause(vm.shows_pause());
    window.set_can_skip(vm.can_skip());
    window.set_current_track_id(vm.current_track.map(|TrackId(id)| id as i32).unwrap_or(-1));
    window.set_position_ms(vm.position_ms as i32);
    window.set_error_banner(vm.error_banner.clone().unwrap_or_default().into());
    window.set_status(vm.status.clone().unwrap_or_default().into());
    window.set_has_library(vm.root.is_some());
    let now = vm.now.as_ref();
    let text = |part: fn(&NowPlaying) -> &str| now.map(part).unwrap_or_default();
    window.set_now_title(text(|n| &n.title).into());
    window.set_now_subtitle(text(|n| &n.subtitle).into());
    window.set_duration_ms(now.map_or(0, |n| n.duration_ms as i32));
    window.set_playing_row(vm.playing_row());
    // The track list is owned by TrackListModel, wired to the window once at
    // startup in main.rs — rebuilding it here would cost a full reprojection on
    // every 50 ms playback tick.
}

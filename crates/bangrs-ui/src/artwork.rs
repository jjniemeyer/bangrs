//! The window's side of cover downloads.

use crate::dispatcher::Dispatcher;
use crate::side_effects::MainSideEffects;
use bangrs_core::{Cover, ReleaseId};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Weak, mpsc};
use std::{fs, io};

/// What the window needs to ask for covers.
pub struct Artwork {
    pub requests: mpsc::Sender<ReleaseId>,
    /// Shared with the worker.
    pub online: Arc<AtomicBool>,
    pub setting: Setting,
}

/// An on/off choice kept as an empty file: there means on. Without a path
/// it is off at startup and nothing is saved.
pub struct Setting(pub Option<PathBuf>);

impl Setting {
    pub fn is_on(&self) -> bool {
        self.0.as_ref().is_some_and(|p| p.exists())
    }

    pub fn save(&self, on: bool) -> io::Result<()> {
        match (&self.0, on) {
            (None, _) => Ok(()),
            (Some(p), true) => {
                p.parent().map_or(Ok(()), fs::create_dir_all)?;
                fs::write(p, b"")
            }
            (Some(p), false) => match fs::remove_file(p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }
}

/// What the worker calls with each cover. It holds the side effects
/// weakly: they own the sender, and the worker stops only once that is
/// gone.
pub fn deliver_to(
    fx: Weak<MainSideEffects>,
    dispatcher: Arc<dyn Dispatcher>,
) -> impl Fn(ReleaseId, Cover) + Send + 'static {
    move |id, cover| {
        let fx = fx.clone();
        dispatcher.dispatch(Box::new(move || {
            if let Some(fx) = fx.upgrade() {
                fx.cover_arrived(id, cover);
            }
        }));
    }
}

//! Reads the years a saved library lacks, one album at a time.

use crate::dispatcher::Dispatcher;
use crate::side_effects::MainSideEffects;
use bangrs_core::TrackId;
use camino::{Utf8Path, Utf8PathBuf};
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

type Years = HashMap<TrackId, Option<u16>>;

/// Runs until the sender is dropped.
pub fn run_years(
    albums: Receiver<Vec<(TrackId, Utf8PathBuf)>>,
    read: impl Fn(&Utf8Path) -> Option<u16>,
    deliver: impl Fn(Years),
) {
    albums.iter().for_each(|files| {
        let found = files.into_iter().map(|(id, path)| (id, read(&path)));
        deliver(found.collect());
    });
}

/// What the thread calls with each album. It holds the side effects
/// weakly: they own the sender, and the thread stops only once that is
/// gone.
pub fn deliver_years_to(
    fx: Weak<MainSideEffects>,
    dispatcher: Arc<dyn Dispatcher>,
) -> impl Fn(Years) + Send + 'static {
    move |found| {
        let fx = fx.clone();
        dispatcher.dispatch(Box::new(move || {
            if let Some(fx) = fx.upgrade() {
                fx.years_arrived(found);
            }
        }));
    }
}

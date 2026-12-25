//! The saved setting, and how the worker ends. No window is needed.

use bangrs_art::{CoverSource, CoverWorker, DiskCache, FetchError};
use bangrs_audio::Volume;
use bangrs_core::{ReleaseId, ViewModel};
use bangrs_ui::PlayerHandle;
use bangrs_ui::artwork::{Artwork, Setting, deliver_to};
use bangrs_ui::dispatcher::SpyDispatcher;
use bangrs_ui::settings::Settings;
use bangrs_ui::side_effects::{EngineLink, MainSideEffects};
use std::sync::{Arc, Mutex, atomic::AtomicU64, mpsc};
use std::thread;
use std::time::Duration;

#[test]
fn the_setting_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bangrs/download-artwork");
    // A new `Setting` each time, as after a restart.
    let setting = || Setting(Some(file.clone()));
    assert!(!setting().is_on(), "off before any choice");
    setting().save(true).unwrap();
    assert!(setting().is_on());
    setting().save(false).unwrap();
    assert!(!setting().is_on());
    setting().save(false).unwrap();
}

struct NoCovers;

impl CoverSource for NoCovers {
    fn front(&self, _: ReleaseId) -> Result<Option<Vec<u8>>, FetchError> {
        Ok(None)
    }
}

#[test]
fn dropping_the_side_effects_ends_the_worker() {
    let (requests, asked) = mpsc::channel();
    let (cmd_tx, _commands) = mpsc::sync_channel(1);
    let (_ev_tx, ev_rx) = crossbeam_channel::bounded(1);
    let fx = Arc::new(MainSideEffects {
        link: Arc::new(Mutex::new(EngineLink {
            handle: PlayerHandle::new(cmd_tx, Arc::new(AtomicU64::new(0))),
            ev_rx,
            track_ids: vec![],
        })),
        vm: Arc::new(Mutex::new(ViewModel::default())),
        handlers: Arc::new(Mutex::new(None)),
        window_weak: Default::default(),
        covers: Default::default(),
        artwork: Artwork {
            requests,
            online: Default::default(),
            setting: Setting(None),
        },
        settings: Settings::new(None),
        years: mpsc::channel().0,
        volume: Volume::default(),
    });
    let worker = CoverWorker {
        cache: DiskCache::new(None),
        source: NoCovers,
        online: fx.artwork.online.clone(),
        gap: Duration::ZERO,
    };
    let spy = Arc::new(SpyDispatcher::default());
    let deliver = deliver_to(Arc::downgrade(&fx), spy);
    let (ended, end) = mpsc::channel();
    thread::spawn(move || {
        worker.run(asked, deliver);
        let _ = ended.send(());
    });
    drop(fx);
    assert!(end.recv_timeout(Duration::from_secs(5)).is_ok());
}

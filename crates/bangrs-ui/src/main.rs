use bangrs_art::{ArchiveSource, CoverWorker, DiskCache, GAP};
use bangrs_audio::Volume;
use bangrs_core::{Library, ViewModel};
use bangrs_scan::{FilesystemScanner, Scanner, Store, read_year};
use bangrs_ui::artwork::{Artwork, Setting, deliver_to};
use bangrs_ui::dispatcher::{Dispatcher, SlintDispatcher};
use bangrs_ui::handlers::{ActivationHandler, SelectionHandler};
use bangrs_ui::picker::{FolderPicker, RfdPicker};
use bangrs_ui::settings::Settings;
use bangrs_ui::side_effects::{EngineLink, MainSideEffects, UiSideEffects, spawn_engine};
use bangrs_ui::years::{deliver_years_to, run_years};
use bangrs_ui::{
    LibraryWork, MainWindow, PickState, bind, on_pick_library, open_last, rescan, restore_settings,
    wire_window,
};
use slint::ComponentHandle;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let window = MainWindow::new()?;
    window.set_tracks(slint::ModelRc::from(bangrs_ui::TrackListModel::new()));

    let vm: Arc<Mutex<ViewModel>> = Arc::new(Mutex::new(ViewModel::default()));
    let volume = Volume::default();
    let link: Arc<Mutex<EngineLink>> = Arc::new(Mutex::new(spawn_engine(
        Arc::new(Library::new(Vec::new())),
        Vec::new(),
        volume.clone(),
    )));
    let handlers: Arc<Mutex<Option<(SelectionHandler, ActivationHandler)>>> =
        Arc::new(Mutex::new(None));

    let picker: Arc<dyn FolderPicker> = Arc::new(RfdPicker);
    let scanner: Arc<dyn Scanner> = Arc::new(FilesystemScanner::new());
    let dispatcher: Arc<dyn Dispatcher> = Arc::new(SlintDispatcher);
    let pick_state = Arc::new(PickState::new());

    let dirs = directories::ProjectDirs::from("", "", "bangrs");
    let store = Store {
        cache: dirs.as_ref().map(|d| d.cache_dir().to_path_buf()),
        last: dirs.as_ref().map(|d| d.config_dir().join("last-library")),
    };
    let covers = dirs.as_ref().map(|d| d.cache_dir().join("covers"));
    let settings = Settings::new(dirs.as_ref().map(|d| d.config_dir()));
    restore_settings(&window, &settings);
    volume.set(settings.volume());
    let setting = Setting(dirs.map(|d| d.config_dir().join("download-artwork")));
    let online = Arc::new(AtomicBool::new(setting.is_on()));
    window.set_download_artwork(setting.is_on());
    let (requests, asked) = mpsc::channel();
    let (years, albums) = mpsc::channel();

    let main_fx = Arc::new(MainSideEffects {
        link: link.clone(),
        vm: vm.clone(),
        handlers,
        window_weak: window.as_weak(),
        covers: Default::default(),
        artwork: Artwork {
            requests,
            online: online.clone(),
            setting,
        },
        settings,
        years,
        volume,
    });
    let side_effects: Arc<dyn UiSideEffects> = main_fx.clone();
    wire_window(&window, main_fx.clone());

    // Never joined: a download may take 20 s, and closing the window
    // shouldn't wait for it.
    let worker = CoverWorker {
        cache: DiskCache::new(covers),
        source: ArchiveSource::default(),
        online,
        gap: GAP,
    };
    let deliver = deliver_to(Arc::downgrade(&main_fx), dispatcher.clone());
    thread::spawn(move || worker.run(asked, deliver));
    let deliver = deliver_years_to(Arc::downgrade(&main_fx), dispatcher.clone());
    thread::spawn(move || run_years(albums, read_year, deliver));

    let work = LibraryWork {
        scanner,
        store: Arc::new(store),
        dispatcher,
        pick_state,
        side_effects,
    };
    let w = work.clone();
    window.on_pick_library(move || on_pick_library(picker.clone(), w.clone()));

    let (w, vm_rescan) = (work.clone(), vm.clone());
    window.on_rescan(move || {
        let vm = vm_rescan.lock().unwrap().clone();
        if let Some(root) = vm.root {
            rescan(w.clone(), root.into(), vm.library);
        }
    });
    // Runs once the event loop does, so nothing it sends can be lost.
    slint::Timer::single_shot(Duration::ZERO, move || open_last(work));

    let timer = slint::Timer::default();
    {
        let link = link.clone();
        let vm = vm.clone();
        let window_weak = window.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                let Some(w) = window_weak.upgrade() else {
                    return;
                };
                let mut updated = vm.lock().unwrap().clone();
                let mut saw_event = false;
                {
                    let l = link.lock().unwrap();
                    while let Ok(ev) = l.ev_rx.try_recv() {
                        updated = updated.apply(&ev);
                        saw_event = true;
                    }
                    let pos_ms = l.handle.position().as_millis() as u64;
                    if pos_ms != updated.position_ms {
                        updated.position_ms = pos_ms;
                        saw_event = true;
                    }
                }
                if saw_event {
                    *vm.lock().unwrap() = updated;
                    main_fx.refresh(&w, &vm.lock().unwrap());
                }
            },
        );
    }

    bind(&window, &vm.lock().unwrap());
    window.run()?;

    let _ = link.lock().unwrap().handle.clone().shutdown();
    Ok(())
}

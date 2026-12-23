use bangrs_core::{Library, ViewModel};
use bangrs_scan::{FilesystemScanner, Scanner};
use bangrs_ui::artwork::{Artwork, Setting};
use bangrs_ui::dispatcher::{Dispatcher, SlintDispatcher};
use bangrs_ui::handlers::{ActivationHandler, SelectionHandler};
use bangrs_ui::picker::{FolderPicker, RfdPicker};
use bangrs_ui::side_effects::{EngineLink, MainSideEffects, UiSideEffects, spawn_engine};
use bangrs_ui::{MainWindow, PickState, bind, on_pick_library, wire_window};
use slint::ComponentHandle;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let window = MainWindow::new()?;
    window.set_tracks(slint::ModelRc::from(bangrs_ui::TrackListModel::new()));

    let vm: Arc<Mutex<ViewModel>> = Arc::new(Mutex::new(ViewModel::default()));
    let link: Arc<Mutex<EngineLink>> = Arc::new(Mutex::new(spawn_engine(
        Arc::new(Library::new(Vec::new())),
        Vec::new(),
    )));
    let handlers: Arc<Mutex<Option<(SelectionHandler, ActivationHandler)>>> =
        Arc::new(Mutex::new(None));

    let picker: Arc<dyn FolderPicker> = Arc::new(RfdPicker);
    let scanner: Arc<dyn Scanner + Send + Sync> = Arc::new(FilesystemScanner::new());
    let dispatcher: Arc<dyn Dispatcher> = Arc::new(SlintDispatcher);
    let pick_state = Arc::new(PickState::new());
    let main_fx = Arc::new(MainSideEffects {
        link: link.clone(),
        vm: vm.clone(),
        handlers,
        window_weak: window.as_weak(),
        covers: Default::default(),
        artwork: Artwork {
            requests: mpsc::channel().0,
            online: Default::default(),
            setting: Setting(None),
        },
    });
    let side_effects: Arc<dyn UiSideEffects> = main_fx.clone();
    wire_window(&window, main_fx.clone());

    {
        let picker = picker.clone();
        let scanner = scanner.clone();
        let dispatcher = dispatcher.clone();
        let pick_state = pick_state.clone();
        let side_effects = side_effects.clone();
        window.on_pick_library(move || {
            on_pick_library(
                picker.clone(),
                scanner.clone(),
                dispatcher.clone(),
                pick_state.clone(),
                side_effects.clone(),
            );
        });
    }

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

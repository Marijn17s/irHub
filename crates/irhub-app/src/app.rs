//! The UI thread which owns the window, tray and UI state, and routes between the UI and the engine

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use irhub_core::engine::{self, EngineHandle, Timing};
use irhub_core::{Command, Store, ViewState};
use irhub_platform::OsPlatform;
use slint::{CloseRequestResponse, ComponentHandle, Model, SharedString, VecModel};

use crate::bridge::Models;
use crate::dialogs::Dialogs;
use crate::editor::EditorSession;
use crate::hotkey::Hotkey;
use crate::icons::IconCache;
use crate::{Hub, MainWindow, Tray};

pub struct App {
    pub window: MainWindow,
    pub tray: Tray,
    pub engine: EngineHandle,
    pub store: Store,
    pub models: Models,
    pub icons: RefCell<IconCache>,
    pub view: RefCell<Option<Arc<ViewState>>>,
    pub editor: RefCell<Option<EditorSession>>,
    pub dialogs: Dialogs,
    pub hotkey: RefCell<Option<Hotkey>>,
    pub update: RefCell<Option<velopack::UpdateInfo>>,
    pub settings_sent: Cell<u64>,
    window_visible: Cell<bool>,
    quitting: Cell<bool>,
    self_ref: RefCell<Weak<App>>,
}

/// When to trim memory after the window is hidden, and after starting in the tray (icons and the update check finish first)
const TRIM_AFTER_HIDE: Duration = Duration::from_secs(2);
const TRIM_AFTER_START: Duration = Duration::from_secs(15);

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
}

/// Run `f` with the app on the UI thread
pub fn post(f: impl FnOnce(&Rc<App>) + Send + 'static) {
    let queued = slint::invoke_from_event_loop(move || {
        APP.with(|cell| {
            if let Some(app) = cell.get() {
                f(app);
            }
        });
    });
    if queued.is_err() {
        tracing::debug!("UI event loop has stopped, dropped a UI update");
    }
}

pub fn spawn_thread(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        tracing::error!("Failed to start the {name} thread: {e}");
    }
}

/// Creates everything and runs the event loop until exit
pub fn run(store: Store, start_hidden: bool) -> anyhow::Result<()> {
    select_renderer();
    let window = MainWindow::new()?;
    let tray = Tray::new()?;
    let settings = store.load_settings();

    let engine_cell: Arc<OnceLock<EngineHandle>> = Arc::default();
    let for_sim = Arc::clone(&engine_cell);
    let sim = irhub_sim::spawn_iracing(move |connected| {
        if let Some(engine) = for_sim.get() {
            engine.send(Command::SdkConnected(connected));
        }
    });
    let (engine, _engine_thread) = engine::spawn(
        Arc::new(OsPlatform::new()),
        store.clone(),
        Box::new(sim),
        Timing::default(),
        |event| post(move |app| app.on_engine_event(event)),
    );
    let _ = engine_cell.set(engine.clone());

    let app = Rc::new(App {
        models: Models::new(),
        window,
        tray,
        engine,
        store,
        icons: RefCell::default(),
        view: RefCell::default(),
        editor: RefCell::default(),
        dialogs: Dialogs::default(),
        hotkey: RefCell::default(),
        update: RefCell::default(),
        settings_sent: Cell::new(0),
        window_visible: Cell::new(false),
        quitting: Cell::new(false),
        self_ref: RefCell::default(),
    });
    *app.self_ref.borrow_mut() = Rc::downgrade(&app);
    APP.with(|cell| {
        let _ = cell.set(Rc::clone(&app));
    });

    app.init_ui();
    crate::instance::listen(|| post(|app| app.show_window()));
    app.hub()
        .set_beta_updates(crate::updater::betas_enabled(&settings));
    crate::updater::check(&app, false);
    if settings.enable_global_hotkey {
        app.set_hotkey(true);
    }

    app.tray.show()?;
    if start_hidden || settings.start_minimized {
        tracing::info!("Starting minimized to system tray");
        app.trim_memory_later(TRIM_AFTER_START);
    } else {
        app.show_window();
        tracing::info!("Main window shown");
    }
    #[cfg(debug_assertions)]
    dev_view(&app);
    slint::run_event_loop_until_quit()?;
    Ok(())
}

#[cfg(debug_assertions)]
fn dev_view(app: &Rc<App>) {
    use crate::{Page, Updater};
    let Ok(view) = std::env::var("IRHUB_DEV_VIEW") else {
        return;
    };
    let weak = app.weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(1500), move || {
        let Some(app) = weak.upgrade() else { return };
        let hub = app.hub();
        match view.as_str() {
            "activity" => hub.set_page(Page::Activity),
            "settings" => hub.set_page(Page::Settings),
            "about" => hub.set_page(Page::About),
            "editor" => {
                let first = app
                    .view
                    .borrow()
                    .as_ref()
                    .and_then(|v| v.apps.first().map(|a| a.program.id));
                if let Some(id) = first {
                    crate::editor::open_existing(&app, &id.to_string());
                }
            }
            "prompt" => hub.invoke_new_profile(),
            "confirm" => hub.invoke_delete_profile(hub.get_active_profile()),
            "update" => {
                let u = app.window.global::<Updater>();
                u.set_new_version("2.1.0".into());
                u.set_notes(crate::notes::to_model(include_str!("../../../RELEASENOTES.md")));
                u.set_open(true);
            }
            "toast" => {
                crate::bridge::toast_local(&app, irhub_core::Level::Success, "Started 4 apps");
                crate::bridge::toast_local(
                    &app,
                    irhub_core::Level::Error,
                    "Couldn't start SimHub: administrator permission was declined",
                );
            }
            _ => {}
        }
    });
}

fn select_renderer() {
    let selected = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select();
    if let Err(e) = selected {
        tracing::warn!("Software renderer is unavailable, using Slint's default renderer: {e}");
    }
}

impl App {
    pub fn weak(&self) -> Weak<App> {
        self.self_ref.borrow().clone()
    }

    pub fn hub(&self) -> Hub<'_> {
        self.window.global::<Hub>()
    }

    pub fn send(&self, command: Command) {
        self.engine.send(command);
    }

    fn init_ui(self: &Rc<Self>) {
        let hub = self.hub();
        hub.set_version(env!("IRHUB_VERSION").into());
        hub.set_data_folder(self.store.root().to_string_lossy().as_ref().into());
        self.models.attach(self);
        crate::bridge::wire_hub(self);
        crate::editor::wire(self);
        crate::dialogs::wire(self);
        crate::updater::wire(self);
        self.wire_tray();
        self.watch_window_state();

        let weak = self.weak();
        self.window.window().on_close_requested(move || {
            let Some(app) = weak.upgrade() else {
                return CloseRequestResponse::HideWindow;
            };
            let close_to_tray = app
                .view
                .borrow()
                .as_ref()
                .is_none_or(|v| v.settings.close_to_tray);
            if close_to_tray {
                app.set_window_visible(false);
                tracing::info!("Closed to system tray");
                CloseRequestResponse::HideWindow
            } else {
                tracing::info!("Main window closed, quitting");
                app.request_quit();
                CloseRequestResponse::KeepWindowShown
            }
        });
    }

    fn wire_tray(self: &Rc<Self>) {
        let tray = &self.tray;
        tray.on_show_window(cb!(self, |app| {
            tracing::info!("Recovered from system tray");
            app.show_window()
        }));
        tray.on_start_all(cb!(self, |app| {
            tracing::info!("User clicked 'Start all' in the tray menu");
            app.send(Command::StartAll)
        }));
        tray.on_stop_all(cb!(self, |app| {
            tracing::info!("User clicked 'Stop all' in the tray menu");
            app.send(Command::StopAll)
        }));
        tray.on_switch_profile(cb!(self, |app, name: SharedString| {
            tracing::info!("User clicked 'Switch to profile' for '{name}' in the tray menu");
            app.send(Command::SwitchProfile(name.into()))
        }));
        tray.on_quit(cb!(self, |app| {
            tracing::info!("User clicked 'Quit' in the tray menu");
            app.request_quit()
        }));
    }

    // window

    pub fn repaint_all(&self) {
        self.window.set_repaint_phase(!self.window.get_repaint_phase());
    }

    /// Hide to tray on minimize and repaint after a restore
    fn watch_window_state(&self) {
        use slint::winit_030::winit::event::WindowEvent;
        use slint::winit_030::{EventResult, WinitWindowAccessor};
        let weak = self.weak();
        let mut minimized = false;
        self.window.window().on_winit_window_event(move |_, event| {
            let restored = match event {
                WindowEvent::Resized(size) if size.width == 0 || size.height == 0 => {
                    if !minimized {
                        post(|app| app.minimized());
                    }
                    minimized = true;
                    false
                }
                WindowEvent::Resized(_) => {
                    let restored = std::mem::take(&mut minimized);
                    if restored {
                        post(|app| app.set_window_visible(true));
                    }
                    restored
                }
                WindowEvent::Focused(true) | WindowEvent::Occluded(false) => true,
                _ => false,
            };
            if restored && let Some(app) = weak.upgrade() {
                app.repaint_all();
            }
            EventResult::Propagate
        });
    }

    pub fn show_window(&self) {
        if let Err(e) = self.window.show() {
            tracing::error!("Failed to show the main window: {e}");
            return;
        }
        self.repaint_all();
        self.set_window_visible(true);
        if self.window.window().is_minimized() {
            self.window.window().set_minimized(false);
        }
        if let Some(hwnd) = native_handle(&self.window) {
            irhub_platform::bring_to_front(hwnd);
        }
    }

    pub fn hide_window(&self) {
        let _ = self.window.hide();
        self.set_window_visible(false);
    }

    fn set_window_visible(&self, visible: bool) {
        if self.window_visible.replace(visible) == visible {
            return;
        }
        self.send(Command::WindowVisible(visible));
        if !visible {
            self.trim_memory_later(TRIM_AFTER_HIDE);
        }
    }

    /// Trim memory after `delay` if the window is still hidden so the work of hiding and startup is done first
    fn trim_memory_later(&self, delay: Duration) {
        let weak = self.weak();
        slint::Timer::single_shot(delay, move || {
            if let Some(app) = weak.upgrade()
                && !app.window_visible.get()
                && !app.quitting.get()
            {
                tracing::debug!("Window is hidden, trimming memory");
                irhub_platform::trim_memory();
            }
        });
    }

    /// Window was minimized
    fn minimized(&self) {
        let to_tray = self
            .view
            .borrow()
            .as_ref()
            .is_none_or(|v| v.settings.minimize_to_tray);
        if !self.window.window().is_minimized() {
            return;
        }
        if to_tray {
            self.hide_window();
            tracing::info!("Minimized to system tray");
        } else {
            self.set_window_visible(false);
        }
    }

    pub fn toggle_window(&self) {
        if self.window_visible.get() && !self.window.window().is_minimized() {
            tracing::info!("Global hotkey pressed - minimizing to tray");
            self.hide_window();
        } else {
            tracing::info!("Global hotkey pressed - recovering from tray");
            self.show_window();
        }
    }

    pub fn set_hotkey(&self, enabled: bool) {
        let mut slot = self.hotkey.borrow_mut();
        match (enabled, slot.is_some()) {
            (true, false) => {
                tracing::info!("Global hotkey enabled - registering hotkey");
                *slot = Hotkey::register(|| post(|app| app.toggle_window()));
            }
            (false, true) => {
                tracing::info!("Global hotkey disabled - unregistering hotkey");
                *slot = None;
            }
            _ => {}
        }
    }

    // quitting

    pub fn request_quit(self: &Rc<Self>) {
        if self.quitting.get() {
            tracing::debug!("Quit requested while already quitting");
            return;
        }
        let running = self.view.borrow().as_ref().map_or(0, |v| {
            v.apps
                .iter()
                .filter(|a| a.program.stopped_on_quit(&a.state))
                .count()
        });
        if running == 0 {
            tracing::info!("Quit requested, no apps are running");
            self.quit(false);
            return;
        }
        tracing::info!("Quit requested, {running} app(s) still running. Asking whether to stop them");
        self.show_window();
        let plural = if running == 1 { "app is" } else { "apps are" };
        self.dialogs.confirm(
            self,
            crate::dialogs::ConfirmSpec {
                title: "Quit irHub?".into(),
                message: format!("{running} {plural} still running. Stop them before quitting?"),
                confirm_label: "Stop & quit".into(),
                secondary_label: "Quit".into(),
                danger: false,
            },
            |app| app.quit(true),
            Some(Box::new(|app: &Rc<App>| app.quit(false))),
        );
    }

    fn quit(&self, stop_apps: bool) {
        tracing::info!("Closing application.. Stop apps: {stop_apps}");
        self.quitting.set(true);
        if stop_apps {
            crate::bridge::toast_local(self, irhub_core::Level::Info, "Stopping apps…");
        }
        self.send(Command::Shutdown { stop_apps });
    }

    pub fn finish_quit(&self) {
        tracing::info!("Shutdown complete, closing window and tray icon");
        let _ = self.tray.hide();
        let _ = self.window.hide();
        let _ = slint::quit_event_loop();
    }
}

fn native_handle(window: &MainWindow) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Helper: set `VecModel` to `items` only where rows differ (keeps scroll/hover state)
pub fn sync_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    if model.row_count() != items.len() {
        model.set_vec(items);
        return;
    }
    for (i, item) in items.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&item) {
            model.set_row_data(i, item);
        }
    }
}

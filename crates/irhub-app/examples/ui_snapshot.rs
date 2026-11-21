//! Renders irHub's UI offscreen into PNGs, for checking visuals without opening a window, moving
//! the mouse or taking focus (safe while a sim runs). Uses fake data, never the engine.
//!
//! `cargo run -p irhub-app --example ui_snapshot -- <out-dir>`
//!
//! Each scene sets up the UI, optionally sends pointer events (to open menus or scroll), and saves
//! `<scene>.png`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::path::PathBuf;
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, SharedString, VecModel};

#[allow(clippy::all, clippy::restriction, unsafe_op_in_unsafe_fn)]
mod ui {
    slint::include_modules!();
}
use ui::*;

const W: u32 = 1120;
const H: u32 = 740;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl slint::platform::Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn row(name: &str, status: AppStatus, ui: bool, sim: bool, note: &str, detail: &str) -> AppRow {
    AppRow {
        id: name.into(),
        name: name.into(),
        initial: name[..1].into(),
        path: format!(r"C:\Program Files\{name}\{name}.exe").into(),
        icon: Default::default(),
        status,
        detail: detail.into(),
        starts_with_ui: ui,
        starts_with_sim: sim,
        window_note: note.into(),
    }
}

fn found(name: &str, path: &str) -> DetectedRow {
    DetectedRow {
        id: name.into(),
        name: name.into(),
        initial: name[..1].into(),
        path: path.into(),
        icon: Default::default(),
    }
}

fn detected() -> Vec<DetectedRow> {
    vec![
        found(
            "GO FAST",
            r"C:\Users\me\AppData\Local\GOFast\current\GOFast.App.exe",
        ),
        found("GSI simOS", r"C:\Program Files\GSI simOS\GSISimOS.exe"),
        found(
            "irSidekick Livery",
            r"C:\Users\me\AppData\Local\Programs\irSidekick\Livery\irSidekickLivery.exe",
        ),
        found("OBS Studio", r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
        found(
            "Stream Deck",
            r"C:\Program Files\Elgato\StreamDeck\StreamDeck.exe",
        ),
    ]
}

fn fill(window: &MainWindow) {
    let hub = window.global::<Hub>();
    let apps = vec![
        row("SimHub", AppStatus::Running, false, true, "", ""),
        row("Crew Chief", AppStatus::Starting, false, true, "", ""),
        row("Garage 61", AppStatus::Stopped, false, true, "", ""),
        row("RaceLab", AppStatus::Stopping, false, true, "To tray", ""),
        row("Simucube Tuner", AppStatus::Running, true, true, "To tray", ""),
        row(
            "Trading Paints",
            AppStatus::Failed,
            true,
            false,
            "",
            "Couldn't start: administrator permission was declined",
        ),
        row(
            "iOverlay",
            AppStatus::NotFound,
            false,
            true,
            "",
            "Not found at C:\\Old\\iOverlay.exe",
        ),
        row("Track Titan", AppStatus::Stopped, false, false, "Minimized", ""),
        row("OBS Studio", AppStatus::Stopped, false, false, "", ""),
        row("Stream Deck", AppStatus::Running, true, false, "Minimized", ""),
        row("Kapps", AppStatus::Stopped, false, true, "", ""),
        row("MarvinsAIRA", AppStatus::Stopped, false, true, "", ""),
        row("VRS", AppStatus::Stopped, true, false, "", ""),
        row("Discord", AppStatus::Stopped, false, false, "Minimized", ""),
        row("Spotify", AppStatus::Stopped, false, false, "", ""),
    ];
    hub.set_apps(ModelRc::new(VecModel::from(apps)));
    hub.set_running_count(3);
    let profiles: Vec<SharedString> = ["main", "endurance", "sprint"].map(Into::into).to_vec();
    hub.set_profiles(ModelRc::new(VecModel::from(profiles)));
    hub.set_active_profile("main".into());
    hub.set_default_profile("main".into());
    hub.set_iracing_ui(true);
    hub.set_version("2.0.0".into());
    hub.set_minimize_to_tray(true);
    hub.set_global_hotkey(true);

    let e = window.global::<Editor>();
    e.set_name("SimHub".into());
    e.set_path(r"C:\Program Files (x86)\SimHub\SimHubWPF.exe".into());
    e.set_start_sim(true);
    e.set_stop_sim(true);
    e.set_behaviour(2);
    e.set_in_start_all(true);
    e.set_in_stop_all(true);
}

struct Scene {
    window: Rc<MinimalSoftwareWindow>,
    out: PathBuf,
}

impl Scene {
    fn render(&self, name: &str) {
        slint::platform::update_timers_and_animations();
        let size = self.window.size();
        let (w, h) = (size.width, size.height);
        let mut buffer = vec![Rgb8Pixel::default(); (w * h) as usize];
        // NewBuffer: always repaint everything, so each PNG is complete.
        self.window.draw_if_needed(|renderer| {
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            renderer.render(&mut buffer, w as usize);
        });
        self.window.request_redraw();
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let path = self.out.join(format!("{name}.png"));
        image::save_buffer(&path, &bytes, w, h, image::ExtendedColorType::Rgb8).unwrap();
        println!("saved {}", path.display());
    }

    fn click(&self, x: f32, y: f32, button: PointerEventButton) {
        let position = LogicalPosition::new(x, y);
        self.window.dispatch_event(WindowEvent::PointerMoved { position });
        self.window
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        self.window
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        slint::platform::update_timers_and_animations();
    }

    fn hover(&self, x: f32, y: f32) {
        self.window.dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(x, y),
        });
    }

    fn scroll(&self, x: f32, y: f32, delta_y: f32) {
        let position = LogicalPosition::new(x, y);
        self.window.dispatch_event(WindowEvent::PointerMoved { position });
        self.window.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        });
        slint::platform::update_timers_and_animations();
    }

    fn resize(&self, w: u32, h: u32) {
        self.window.set_size(PhysicalSize::new(w, h));
    }

    fn escape(&self) {
        let key: SharedString = slint::platform::Key::Escape.into();
        self.window
            .dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
        self.window.dispatch_event(WindowEvent::KeyReleased { text: key });
    }
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .map_or_else(|| PathBuf::from("target/ui-snapshots"), PathBuf::from);
    std::fs::create_dir_all(&out).unwrap();

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(W, H));
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();

    let ui = MainWindow::new().unwrap();
    fill(&ui);
    ui.show().unwrap();
    let s = Scene { window, out };
    run(&ui, &s);
}

fn run(ui: &MainWindow, s: &Scene) {
    s.render("apps");

    let hub = ui.global::<Hub>();
    hub.set_iracing_sim(true);
    hub.set_iracing_connected(true);
    s.resize(900, 600);
    s.render("apps-min-size");
    s.resize(W, H);
    hub.set_iracing_sim(false);
    hub.set_iracing_connected(false);

    s.click(255.0, 167.0, PointerEventButton::Left);
    s.hover(150.0, 260.0);
    s.render("menu-row");
    s.escape();
    s.click(680.0, 230.0, PointerEventButton::Right);
    s.render("menu-right-click");
    s.escape();

    // Profile switcher.
    s.click(110.0, 28.0, PointerEventButton::Left);
    s.render("menu-profile");
    s.escape();

    // Editor: top, then scrolled to the end; the page behind must not scroll.
    ui.global::<Editor>().set_open(true);
    s.render("editor");
    for _ in 0..12 {
        s.scroll(560.0, 450.0, -120.0);
    }
    s.render("editor-scrolled");
    // Wheel over the dimmed page next to the dialog.
    for _ in 0..12 {
        s.scroll(150.0, 450.0, -120.0);
    }
    ui.global::<Editor>().set_open(false);
    s.render("apps-after-wheel-on-dialog");
    // Control: the same wheel without a dialog does scroll the list.
    for _ in 0..12 {
        s.scroll(600.0, 450.0, -120.0);
    }
    s.render("apps-after-wheel-no-dialog");

    hub.set_apps_as_list(true);
    s.render("apps-list");
    s.resize(900, 600);
    s.render("apps-list-min-size");
    s.resize(W, H);
    s.click(400.0, 300.0, PointerEventButton::Right);
    s.render("menu-list");
    s.escape();
    hub.set_apps_as_list(false);

    let c = ui.global::<Confirm>();
    c.set_title("Quit irHub?".into());
    c.set_message("2 apps are still running. Stop them before quitting?".into());
    c.set_confirm_label("Stop & quit".into());
    c.set_secondary_label("Quit".into());
    c.set_open(true);
    s.render("confirm");
    c.set_open(false);

    ui.global::<Hub>().set_page(Page::Settings);
    s.render("settings");
    s.click(870.0, 611.0, PointerEventButton::Left);
    s.render("menu-default-profile");
    s.escape();

    let log = |time: &str, kind, message: &str| LogRow {
        time: time.into(),
        kind,
        message: message.into(),
    };
    hub.set_activity(ModelRc::new(VecModel::from(vec![
        log("19:42:07", NoticeKind::Info, "iRacing session started"),
        log("19:42:08", NoticeKind::Success, "Started SimHub"),
        log("19:42:09", NoticeKind::Success, "Started Crew Chief"),
        log(
            "19:42:11",
            NoticeKind::Error,
            "Couldn't start Trading Paints: administrator permission was declined",
        ),
        log(
            "19:42:12",
            NoticeKind::Warning,
            "iOverlay not found at C:\\Old\\iOverlay.exe",
        ),
        log("20:31:55", NoticeKind::Info, "iRacing session ended"),
        log("20:31:56", NoticeKind::Success, "Stopped SimHub"),
    ])));
    hub.set_page(Page::Activity);
    s.render("activity");

    // Toasts (one line and wrapped) over the About page.
    let toast = |id, kind, message: &str| ToastData {
        id,
        kind,
        message: message.into(),
    };
    hub.set_toasts(ModelRc::new(VecModel::from(vec![
        toast(1, NoticeKind::Success, "Switched to profile \"endurance\""),
        toast(
            2,
            NoticeKind::Error,
            "Couldn't start Trading Paints: administrator permission was declined. See the activity log.",
        ),
    ])));
    hub.set_page(Page::About);
    s.render("about-toasts");

    hub.set_toasts(ModelRc::new(VecModel::from(Vec::<ToastData>::new())));
    // The Updates section only shows when irHub is installed
    hub.set_can_update(true);
    hub.set_update_status("You're on the latest version (2.0.0).".into());
    hub.set_beta_updates(true);
    s.render("about-updates");
    hub.set_can_update(false);
    hub.set_update_status("".into());
    hub.set_apps(ModelRc::new(VecModel::from(Vec::<AppRow>::new())));
    hub.set_running_count(0);
    hub.set_page(Page::Apps);
    s.render("apps-empty");

    // Installed apps that aren't added yet
    hub.set_detected(ModelRc::new(VecModel::from(detected())));
    s.render("apps-only-detected");
    hub.set_apps(ModelRc::new(VecModel::from(vec![
        row("SimHub", AppStatus::Running, true, false, "", ""),
        row("Crew Chief", AppStatus::Stopped, false, true, "", ""),
        row("Garage 61", AppStatus::Stopped, true, false, "To tray", ""),
        row("RaceLab", AppStatus::Stopped, false, true, "", ""),
    ])));
    hub.set_running_count(1);
    s.render("apps-detected");
    s.hover(160.0, 400.0);
    s.render("apps-detected-hover");
    s.resize(900, 600);
    s.render("apps-detected-min-size");
    s.resize(W, H);
    hub.set_apps_as_list(true);
    s.render("apps-list-detected");
    hub.set_apps_as_list(false);

    hub.set_hidden_detected(2);
    hub.set_page(Page::Settings);
    s.render("settings-hidden-detected");
}

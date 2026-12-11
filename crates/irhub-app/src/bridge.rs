//! Engine -> UI: turns [`ViewState`]s and notices into the `Hub` global's models, and wires the `Hub` callbacks back to engine commands

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use irhub_core::detect::Detected;
use irhub_core::domain::program::ProgramId;
use irhub_core::domain::{RunState, Settings, WindowBehaviour};
use irhub_core::{AppView, Command, Event, Level, Notice, ViewState};
use slint::{ModelRc, SharedString, VecModel};

use crate::app::{App, post, sync_model};
use crate::dialogs::{ConfirmSpec, PromptSpec};
use crate::{AppRow, AppStatus, DetectedRow, LogRow, NoticeKind, Page, ToastData};

const MAX_TOASTS: usize = 3;
const MAX_ACTIVITY: usize = 500;

pub struct Models {
    apps: Rc<VecModel<AppRow>>,
    detected: Rc<VecModel<DetectedRow>>,
    profiles: Rc<VecModel<SharedString>>,
    toasts: Rc<VecModel<ToastData>>,
    activity: Rc<VecModel<LogRow>>,
    next_toast: std::cell::Cell<i32>,
}

impl Models {
    pub fn new() -> Self {
        Self {
            apps: Rc::default(),
            detected: Rc::default(),
            profiles: Rc::default(),
            toasts: Rc::default(),
            activity: Rc::default(),
            next_toast: std::cell::Cell::new(1),
        }
    }

    pub fn attach(&self, app: &App) {
        let hub = app.hub();
        hub.set_apps(ModelRc::from(self.apps.clone()));
        hub.set_detected(ModelRc::from(self.detected.clone()));
        hub.set_profiles(ModelRc::from(self.profiles.clone()));
        hub.set_toasts(ModelRc::from(self.toasts.clone()));
        hub.set_activity(ModelRc::from(self.activity.clone()));
        app.tray.set_profiles(ModelRc::from(self.profiles.clone()));
    }
}

impl App {
    pub fn on_engine_event(self: &Rc<Self>, event: Event) {
        match event {
            Event::State(view) => self.apply_view(view),
            Event::Toast(notice) => {
                push_activity(self, &notice);
                push_toast(self, notice.level, &notice.message);
            }
            Event::Activity(notice) => push_activity(self, &notice),
            Event::ShutdownComplete => self.finish_quit(),
        }
    }

    fn apply_view(self: &Rc<Self>, view: Arc<ViewState>) {
        let hub = self.hub();
        let previous = self.view.borrow_mut().replace(Arc::clone(&view));

        sync_model(
            &self.models.profiles,
            view.profiles.iter().map(SharedString::from).collect(),
        );
        hub.set_active_profile(view.active_profile.as_str().into());
        hub.set_default_profile(view.settings.default_profile.as_str().into());
        hub.set_iracing_ui(view.iracing.ui_running);
        hub.set_iracing_sim(view.iracing.sim_running);
        hub.set_iracing_connected(view.iracing.sdk_connected);

        let s = &view.settings;

        if view.settings_updates >= self.settings_sent.get() {
            hub.set_start_with_windows(s.start_with_windows);
            hub.set_start_minimized(s.start_minimized);
            hub.set_global_hotkey(s.enable_global_hotkey);
            hub.set_minimize_to_tray(s.minimize_to_tray);
            hub.set_close_to_tray(s.close_to_tray);
            hub.set_apps_as_list(s.apps_as_list);
            hub.set_show_detected_apps(s.show_detected_apps);
            hub.set_beta_updates(crate::updater::betas_enabled(s));
        }
        hub.set_hidden_detected(view.hidden_detected as i32);
        if previous
            .as_ref()
            .is_none_or(|p| p.settings.enable_global_hotkey != s.enable_global_hotkey)
        {
            self.set_hotkey(s.enable_global_hotkey);
        }

        let running = view.apps.iter().filter(|a| a.state == RunState::Running).count();
        hub.set_running_count(running as i32);
        self.tray.set_active_profile(view.active_profile.as_str().into());
        self.tray.set_any_running(running > 0);
        self.tray.set_has_apps(!view.apps.is_empty());

        crate::editor::on_view_changed(self);
        {
            // Drop icons nothing shows anymore
            let editor = self.editor.borrow();
            let editing = editor.as_ref().map(|e| e.icon_source());
            self.icons.borrow_mut().retain(icon_sources(&view).chain(editing));
        }
        self.request_icons(icon_sources(&view));
        self.refresh_app_rows();
    }

    pub fn refresh_app_rows(&self) {
        let (rows, detected): (Vec<AppRow>, Vec<DetectedRow>) = match self.view.borrow().as_ref() {
            Some(view) => (
                view.apps.iter().map(|a| self.app_row(a)).collect(),
                view.detected.iter().map(|d| self.detected_row(d)).collect(),
            ),
            None => Default::default(),
        };
        sync_model(&self.models.apps, rows);
        sync_model(&self.models.detected, detected);
    }

    fn detected_row(&self, d: &Detected) -> DetectedRow {
        DetectedRow {
            id: d.id.as_str().into(),
            name: d.name.as_str().into(),
            initial: initial_of(&d.name).into(),
            path: d.path.as_str().into(),
            icon: self.icons.borrow().get(&d.path).unwrap_or_default(),
        }
    }

    fn app_row(&self, app: &AppView) -> AppRow {
        let p = &app.program;
        let (status, detail) = match &app.state {
            RunState::Stopped => (AppStatus::Stopped, String::new()),
            RunState::Starting => (AppStatus::Starting, String::new()),
            RunState::Running => (AppStatus::Running, String::new()),
            RunState::Stopping => (AppStatus::Stopping, String::new()),
            RunState::NotFound => (AppStatus::NotFound, format!("Not found: {}", p.file_path)),
            RunState::Failed(reason) => (AppStatus::Failed, format!("Couldn't start: {reason}")),
        };
        let window_note = match p.window_behaviour() {
            WindowBehaviour::Normal => "",
            WindowBehaviour::StartHidden => "Hidden",
            WindowBehaviour::MinimizeToTray => "Minimized",
            WindowBehaviour::CloseToTray => "To tray",
        };
        AppRow {
            id: p.id.to_string().into(),
            name: p.name.as_str().into(),
            initial: initial_of(&p.name).into(),
            path: p.file_path.as_str().into(),
            icon: self.icons.borrow().get(p.icon_source()).unwrap_or_default(),
            status,
            detail: detail.into(),
            starts_with_ui: p.start_with_iracing_ui,
            starts_with_sim: p.start_with_iracing_sim,
            window_note: window_note.into(),
        }
    }

    pub fn request_icons<'a>(&self, sources: impl IntoIterator<Item = &'a str>) {
        let wanted: Vec<String> = {
            let mut cache = self.icons.borrow_mut();
            sources
                .into_iter()
                .filter(|s| cache.claim(s))
                .map(str::to_owned)
                .collect()
        };
        crate::icons::load_in_background(wanted, |source, pixels| {
            post(move |app| {
                app.icons.borrow_mut().store(&source, pixels);
                app.refresh_app_rows();
                crate::editor::on_icon_loaded(app, &source);
            });
        });
    }

    pub fn program(&self, id: &str) -> Option<irhub_core::domain::Program> {
        let id = ProgramId::parse(id)?;
        self.view
            .borrow()
            .as_ref()?
            .apps
            .iter()
            .find(|a| a.program.id == id)
            .map(|a| a.program.clone())
    }

    pub fn current_settings(&self) -> Settings {
        self.view
            .borrow()
            .as_ref()
            .map(|v| v.settings.clone())
            .unwrap_or_default()
    }

    pub fn profiles(&self) -> Vec<String> {
        self.view
            .borrow()
            .as_ref()
            .map(|v| v.profiles.clone())
            .unwrap_or_default()
    }
}

fn icon_sources(view: &ViewState) -> impl Iterator<Item = &str> {
    view.apps
        .iter()
        .map(|a| a.program.icon_source())
        .chain(view.detected.iter().map(|d| d.path.as_str()))
}

fn initial_of(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
}

fn kind_of(level: Level) -> NoticeKind {
    match level {
        Level::Info => NoticeKind::Info,
        Level::Success => NoticeKind::Success,
        Level::Warning => NoticeKind::Warning,
        Level::Error => NoticeKind::Error,
    }
}

pub fn toast_local(app: &App, level: Level, message: &str) {
    push_toast(app, level, message);
}

fn push_toast(app: &App, level: Level, message: &str) {
    let toasts = &app.models.toasts;
    let id = app.models.next_toast.get();
    app.models.next_toast.set(id + 1);
    toasts.push(ToastData {
        id,
        kind: kind_of(level),
        message: message.into(),
    });
    while toasts.row_count() > MAX_TOASTS {
        toasts.remove(0);
    }

    let lifetime = match level {
        Level::Info | Level::Success => Some(Duration::from_secs(4)),
        Level::Warning => Some(Duration::from_secs(8)),
        Level::Error => None,
    };
    if let Some(lifetime) = lifetime {
        let weak = app.weak();
        slint::Timer::single_shot(lifetime, move || {
            if let Some(app) = weak.upgrade() {
                dismiss_toast(&app, id);
            }
        });
    }
}

fn dismiss_toast(app: &App, id: i32) {
    let toasts = &app.models.toasts;
    if let Some(i) = (0..toasts.row_count()).find(|&i| toasts.row_data(i).is_some_and(|t| t.id == id)) {
        toasts.remove(i);
    }
}

fn push_activity(app: &App, notice: &Notice) {
    let time = chrono::DateTime::<chrono::Local>::from(notice.at)
        .format("%H:%M:%S")
        .to_string();
    let activity = &app.models.activity;
    activity.insert(
        0,
        LogRow {
            time: time.into(),
            kind: kind_of(notice.level),
            message: notice.message.as_str().into(),
        },
    );
    if activity.row_count() > MAX_ACTIVITY {
        activity.remove(MAX_ACTIVITY);
    }
}

use slint::Model;

pub fn wire_hub(app: &Rc<App>) {
    let hub = app.hub();
    let id_cmd = |make: fn(ProgramId) -> Command| {
        cb!(
            app,
            |app, id: SharedString| if let Some(id) = ProgramId::parse(&id) {
                app.send(make(id))
            }
        )
    };
    hub.on_start(id_cmd(Command::Start));
    hub.on_stop(id_cmd(Command::Stop));
    hub.on_duplicate_app(id_cmd(Command::DuplicateProgram));
    hub.on_start_all(cb!(app, |app| app.send(Command::StartAll)));
    hub.on_stop_all(cb!(app, |app| app.send(Command::StopAll)));
    hub.on_move_app(cb!(
        app,
        |app, id: SharedString, offset: i32| if let Some(id) = ProgramId::parse(&id) {
            app.send(Command::MoveProgram { id, offset })
        }
    ));
    hub.on_add_app(cb!(app, |app| crate::editor::open_new(&app)));
    hub.on_edit_app(cb!(app, |app, id: SharedString| crate::editor::open_existing(
        &app, &id
    )));
    hub.on_remove_app(cb!(app, |app, id: SharedString| confirm_remove(&app, &id, false)));
    hub.on_open_app_folder(cb!(
        app,
        |app, id: SharedString| if let Some(p) = app.program(&id) {
            let _ = irhub_platform::reveal_in_file_manager(&p.file_path);
        }
    ));

    hub.on_add_detected(cb!(app, |app, id: SharedString| app
        .send(Command::AddDetected(id.into()))));
    hub.on_add_all_detected(cb!(app, |app| app.send(Command::AddAllDetected)));
    hub.on_hide_detected(cb!(app, |app, id: SharedString| app
        .send(Command::HideDetected(id.into()))));
    hub.on_show_hidden_detected(cb!(app, |app| app.send(Command::ShowHiddenDetected)));

    hub.on_switch_profile(cb!(app, |app, name: SharedString| app
        .send(Command::SwitchProfile(name.into()))));
    hub.on_duplicate_profile(cb!(app, |app, name: SharedString| app
        .send(Command::DuplicateProfile(name.into()))));
    hub.on_set_default_profile(cb!(app, |app, name: SharedString| app
        .send(Command::SetDefaultProfile(name.into()))));
    hub.on_new_profile(cb!(app, |app| prompt_profile_name(&app, None)));
    hub.on_rename_profile(cb!(app, |app, name: SharedString| prompt_profile_name(
        &app,
        Some(name.into())
    )));
    hub.on_delete_profile(cb!(app, |app, name: SharedString| confirm_delete_profile(
        &app,
        name.into()
    )));

    hub.on_settings_changed(cb!(app, |app| {
        let hub = app.hub();
        let mut settings = app.current_settings();
        settings.start_with_windows = hub.get_start_with_windows();
        settings.start_minimized = hub.get_start_minimized();
        settings.enable_global_hotkey = hub.get_global_hotkey();
        settings.minimize_to_tray = hub.get_minimize_to_tray();
        settings.close_to_tray = hub.get_close_to_tray();
        settings.apps_as_list = hub.get_apps_as_list();
        settings.show_detected_apps = hub.get_show_detected_apps();
        // Saved only once the user flips it so until then it keeps following the installed build
        let beta_changed = crate::updater::betas_enabled(&settings) != hub.get_beta_updates();
        if beta_changed {
            settings.beta_updates = Some(hub.get_beta_updates());
        }
        app.settings_sent.set(app.settings_sent.get() + 1);
        app.send(Command::UpdateSettings(Box::new(settings)));
        if beta_changed {
            crate::updater::check(&app, false);
        }
    }));
    hub.on_import_iracing_manager(cb!(app, |app| import_iracing_manager(&app)));
    hub.on_open_data_folder(cb!(app, |app| open_path(&app.store.root().to_string_lossy())));
    hub.on_open_logs_folder(cb!(app, |app| open_path(&app.store.logs_dir().to_string_lossy())));
    hub.on_open_url(|url| open_path(&url));
    hub.on_dismiss_toast(cb!(app, |app, id: i32| dismiss_toast(&app, id)));
    hub.on_clear_activity(cb!(app, |app| app.models.activity.set_vec(Vec::new())));
    hub.on_quit(cb!(app, |app| app.request_quit()));
}

fn open_path(target: &str) {
    tracing::info!("Opening {target}");
    if let Err(e) = open::that_detached(target) {
        tracing::warn!("Failed to open {target}: {e}");
    }
}

pub fn confirm_remove(app: &Rc<App>, id: &str, close_editor: bool) {
    let Some(program) = app.program(id) else { return };
    app.dialogs.confirm(
        app,
        ConfirmSpec {
            title: format!("Remove {}?", program.name),
            message: "irHub forgets this app. The program itself isn't uninstalled, changed or stopped."
                .into(),
            confirm_label: "Remove".into(),
            secondary_label: String::new(),
            danger: true,
        },
        move |app| {
            tracing::info!("User confirmed removing {}", program.name);
            if close_editor {
                crate::editor::close(app);
            }
            app.send(Command::RemoveProgram(program.id));
        },
        None,
    );
}

fn prompt_profile_name(app: &Rc<App>, rename: Option<String>) {
    let taken: Vec<String> = app
        .profiles()
        .into_iter()
        .filter(|p| Some(p.as_str()) != rename.as_deref())
        .collect();
    let validate = move |value: &str| -> Result<(), String> {
        let name = irhub_core::domain::validate_profile_name(value).map_err(|e| e.to_string())?;
        if taken
            .iter()
            .any(|p| irhub_core::domain::same_profile_name(p, &name))
        {
            return Err(format!("A profile named \"{name}\" already exists."));
        }
        Ok(())
    };
    let spec = match &rename {
        Some(old) => PromptSpec {
            title: "Rename profile".into(),
            description: format!("Choose a new name for \"{old}\"."),
            label: "Name".into(),
            value: old.clone(),
            confirm_label: "Rename".into(),
        },
        None => PromptSpec {
            title: "New profile".into(),
            description: String::new(),
            label: "Name".into(),
            value: String::new(),
            confirm_label: "Create".into(),
        },
    };
    tracing::info!(
        "Opening profile name dialog. New: {}{}",
        rename.is_none(),
        rename
            .as_ref()
            .map(|r| format!(", profile: '{r}'"))
            .unwrap_or_default()
    );
    app.dialogs
        .prompt(app, spec, validate, move |app, value| match &rename {
            Some(old) => {
                tracing::info!("User confirmed rename profile from '{old}' to '{value}'");
                app.send(Command::RenameProfile {
                    from: old.clone(),
                    to: value,
                })
            }
            None => {
                tracing::info!("User confirmed create new profile with name '{value}'");
                app.send(Command::CreateProfile(value))
            }
        });
}

fn confirm_delete_profile(app: &Rc<App>, name: String) {
    let last = app.profiles().len() <= 1;
    let extra = if last {
        " It's your only profile, so a new empty one is created."
    } else {
        ""
    };
    app.dialogs.confirm(
        app,
        ConfirmSpec {
            title: format!("Delete profile \"{name}\"?"),
            message: format!("Its app list is deleted. The apps stay installed.{extra}"),
            confirm_label: "Delete profile".into(),
            secondary_label: String::new(),
            danger: true,
        },
        move |app| {
            tracing::info!("User confirmed deleting profile '{name}'");
            app.send(Command::DeleteProfile(name.clone()))
        },
        None,
    );
}

fn import_iracing_manager(app: &Rc<App>) {
    let default = dirs::document_dir().map(|d| d.join("iRacingManager").join("settings.xml"));
    let path = match default.filter(|p| p.is_file()) {
        Some(p) => Some(p),
        None => rfd::FileDialog::new()
            .set_title("Select iRacing Manager's settings.xml")
            .add_filter("iRacing Manager settings", &["xml"])
            .pick_file(),
    };
    match path {
        Some(path) => {
            app.send(Command::ImportIracingManager(path));
            app.hub().set_page(Page::Apps);
        }
        None => tracing::info!("No iRacing Manager settings file selected"),
    }
}

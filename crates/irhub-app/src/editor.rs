//! Add/edit app dialog

use std::path::Path;
use std::rc::Rc;

use irhub_core::Command;
use irhub_core::domain::program::{Program, WindowBehaviour, default_name_for, parent_of};
use slint::ComponentHandle;

use crate::Editor;
use crate::app::App;

const MAX_NAME_LEN: usize = 40;

pub struct EditorSession {
    original: Program,
    is_new: bool,
    /// The custom icon file, `None` = use the executable's icon
    custom_icon: Option<String>,
    /// What the preview currently shows
    icon_source: String,
}

impl EditorSession {
    /// The icon the preview shows
    pub fn icon_source(&self) -> &str {
        &self.icon_source
    }
}

pub fn wire(app: &Rc<App>) {
    let e = app.window.global::<Editor>();
    e.on_browse_path(cb!(app, |app| browse_path(&app)));
    e.on_browse_icon(cb!(app, |app| browse_icon(&app)));
    e.on_reset_icon(cb!(app, |app| set_icon(&app, None)));
    e.on_save(cb!(app, |app| save(&app)));
    e.on_cancel(cb!(app, |app| cancel(&app)));
    e.on_remove(cb!(app, |app| {
        let id = app.window.global::<Editor>().get_id();
        crate::bridge::confirm_remove(&app, &id, true);
    }));
}

fn program_files() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramFiles").map(Into::into)
}

/// "Add app": pick the program first then show the editor prefilled
pub fn open_new(app: &Rc<App>) {
    let picked = rfd::FileDialog::new()
        .set_title("Choose the app to add")
        .add_filter("Programs", &["exe", "bat", "cmd"])
        .set_directory(program_files().unwrap_or_default())
        .pick_file();
    match picked {
        Some(path) => open(app, Program::from_path(&path.to_string_lossy()), true),
        None => tracing::info!("No executable selected"),
    }
}

pub fn open_existing(app: &Rc<App>, id: &str) {
    if let Some(program) = app.program(id) {
        open(app, program, false);
    }
}

fn open(app: &Rc<App>, program: Program, is_new: bool) {
    tracing::info!("Opening app editor for {}. New: {is_new}", program.name);
    let e = app.window.global::<Editor>();
    e.set_is_new(is_new);
    e.set_id(program.id.to_string().into());
    e.set_name(program.name.as_str().into());
    e.set_path(program.file_path.as_str().into());
    e.set_args(program.start_arguments.as_str().into());
    e.set_behaviour(program.window_behaviour().index() as i32);
    e.set_start_ui(program.start_with_iracing_ui);
    e.set_stop_ui(program.stop_with_iracing_ui);
    e.set_start_sim(program.start_with_iracing_sim);
    e.set_stop_sim(program.stop_with_iracing_sim);
    e.set_in_start_all(program.include_in_start_all);
    e.set_in_stop_all(program.include_in_stop_all);
    e.set_name_error("".into());
    e.set_path_error("".into());

    let custom_icon = program.custom_icon().map(str::to_owned);
    let icon_source = program.icon_source().to_owned();
    *app.editor.borrow_mut() = Some(EditorSession {
        original: program,
        is_new,
        custom_icon,
        icon_source,
    });
    refresh_icon(app);
    e.set_open(true);
}

pub fn close(app: &App) {
    app.window.global::<Editor>().set_open(false);
    app.editor.borrow_mut().take();
}

/// The program as currently edited
fn edited(app: &App) -> Option<Program> {
    let e = app.window.global::<Editor>();
    let session = app.editor.borrow();
    let session = session.as_ref()?;
    let mut p = session.original.clone();
    p.name = e.get_name().trim().to_owned();
    p.file_path = e.get_path().trim().trim_matches('"').to_owned();
    p.start_arguments = e.get_args().trim().to_owned();
    p.set_window_behaviour(WindowBehaviour::from_index(e.get_behaviour().max(0) as usize));
    p.start_with_iracing_ui = e.get_start_ui();
    p.stop_with_iracing_ui = e.get_stop_ui();
    p.start_with_iracing_sim = e.get_start_sim();
    p.stop_with_iracing_sim = e.get_stop_sim();
    p.include_in_start_all = e.get_in_start_all();
    p.include_in_stop_all = e.get_in_stop_all();
    p.set_custom_icon(session.custom_icon.clone());
    p.normalize();
    Some(p)
}

fn save(app: &Rc<App>) {
    let Some(program) = edited(app) else { return };
    let e = app.window.global::<Editor>();
    let name_error = if program.name.is_empty() {
        "Enter a name.".to_owned()
    } else if program.name.chars().count() > MAX_NAME_LEN {
        format!("Use at most {MAX_NAME_LEN} characters.")
    } else {
        String::new()
    };
    let path_error = if program.file_path.is_empty() {
        "Choose the program to start.".to_owned()
    } else if !Path::new(&program.file_path).is_file() {
        "This file doesn't exist.".to_owned()
    } else {
        String::new()
    };
    e.set_name_error(name_error.as_str().into());
    e.set_path_error(path_error.as_str().into());
    if !name_error.is_empty() || !path_error.is_empty() {
        tracing::info!(
            "Not saving {}: invalid input. Name: '{name_error}', path: '{path_error}'",
            program.name
        );
        return;
    }
    // A new or changed executable may need a fresh icon
    app.icons.borrow_mut().forget(program.icon_source());
    app.send(Command::SaveProgram(Box::new(program)));
    close(app);
}

fn cancel(app: &Rc<App>) {
    let changed = {
        let session = app.editor.borrow();
        match (session.as_ref(), edited(app)) {
            (Some(s), Some(now)) => s.is_new || now != s.original,
            _ => false,
        }
    };
    if !changed {
        tracing::info!("Canceling app editor, nothing changed");
        close(app);
        return;
    }
    let is_new = app.editor.borrow().as_ref().is_some_and(|s| s.is_new);
    tracing::info!("Canceling app editor with unsaved changes. New: {is_new}. Asking to discard");
    app.dialogs.confirm(
        app,
        crate::dialogs::ConfirmSpec {
            title: if is_new {
                "Discard this app?".into()
            } else {
                "Discard changes?".into()
            },
            message: if is_new {
                "The app hasn't been added yet.".into()
            } else {
                "Your changes to this app haven't been saved.".into()
            },
            confirm_label: "Discard".into(),
            secondary_label: String::new(),
            danger: true,
        },
        |app| {
            tracing::info!("User confirmed discarding the changes");
            close(app)
        },
        None,
    );
}

fn browse_path(app: &Rc<App>) {
    let e = app.window.global::<Editor>();
    let current = e.get_path().to_string();
    let mut dialog = rfd::FileDialog::new()
        .set_title("Choose a program")
        .add_filter("Programs", &["exe", "bat", "cmd"]);
    let dir = parent_of(&current);
    dialog = if !dir.is_empty() && Path::new(dir).is_dir() {
        dialog.set_directory(dir)
    } else {
        dialog.set_directory(program_files().unwrap_or_default())
    };
    let Some(path) = dialog.pick_file() else { return };
    let path = path.to_string_lossy().into_owned();
    // Keep a custom name but replace default name
    let name = e.get_name().to_string();
    if name.trim().is_empty() || name == default_name_for(&current) {
        e.set_name(default_name_for(&path).into());
    }
    e.set_path(path.as_str().into());
    e.set_path_error("".into());
    let uses_exe_icon = app
        .editor
        .borrow()
        .as_ref()
        .is_some_and(|s| s.custom_icon.is_none());
    if uses_exe_icon {
        set_icon(app, None);
    }
}

fn browse_icon(app: &Rc<App>) {
    let e = app.window.global::<Editor>();
    let dir = parent_of(&e.get_path()).to_owned();
    let picked = rfd::FileDialog::new()
        .set_title("Choose an icon")
        .add_filter("Images and programs", &["png", "jpg", "jpeg", "ico", "exe"])
        .set_directory(dir)
        .pick_file();
    if let Some(path) = picked {
        set_icon(app, Some(path.to_string_lossy().into_owned()));
    }
}

/// Switches the preview to a custom icon file or back to the program's own icon
fn set_icon(app: &Rc<App>, custom: Option<String>) {
    let e = app.window.global::<Editor>();
    let path = e.get_path().to_string();
    let custom = custom.filter(|c| !c.eq_ignore_ascii_case(&path));
    if let Some(session) = app.editor.borrow_mut().as_mut() {
        session.icon_source = custom.clone().unwrap_or(path);
        session.custom_icon = custom;
    }
    refresh_icon(app);
}

fn refresh_icon(app: &Rc<App>) {
    let Some((source, custom)) = app
        .editor
        .borrow()
        .as_ref()
        .map(|s| (s.icon_source.clone(), s.custom_icon.is_some()))
    else {
        return;
    };
    let e = app.window.global::<Editor>();
    e.set_custom_icon(custom);
    e.set_icon(app.icons.borrow().get(&source).unwrap_or_default());
    app.request_icons([source.as_str()]);
}

pub fn on_icon_loaded(app: &Rc<App>, source: &str) {
    let showing = app
        .editor
        .borrow()
        .as_ref()
        .is_some_and(|s| s.icon_source.eq_ignore_ascii_case(source));
    if showing {
        refresh_icon(app);
    }
}

/// Closes the editor if the app it edits disappeared (removed or the profile changed)
pub fn on_view_changed(app: &Rc<App>) {
    let gone = app
        .editor
        .borrow()
        .as_ref()
        .is_some_and(|s| !s.is_new && app.program(&s.original.id.to_string()).is_none());
    if gone {
        close(app);
    }
}
